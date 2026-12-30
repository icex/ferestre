/*
 * Ferestre's frame counter: an implicit Vulkan layer that writes the time of
 * every successful vkQueuePresentKHR into $FERESTRE_BAR_DIR/frames, for the
 * in-game bar to turn into FPS and frame times.
 *
 * It draws nothing, changes no argument or result, and never allocates,
 * locks or waits while presenting. Without a valid file it hooks no device
 * function at all: the game then gets the next layer's own pointers.
 *
 * The file is 4096 bytes, little endian, created by the launcher (its other
 * end is crates/ferestre-core/src/frames.rs):
 *
 *    0  "FBFR"
 *    4  u32  version, 1
 *    8  u64  frames presented by the followed windows so far
 *   16  u32  pid of the presenting process
 *   20  u32  ring slot the next frame goes to
 *   24  u64  owner, private to this layer: who may write (see below)
 *   64  u64  x 256, CLOCK_MONOTONIC nanoseconds of each present
 *
 * Several windows and processes of one launch can present at once: a store
 * launcher, a splash screen, a crash reporter. Counting all of them would
 * give a rate nobody sees, so one swapchain at a time owns the file. The next
 * to present gets it when the owner is destroyed. Otherwise another takes
 * over in two cases:
 *
 *  - it is steady, 10 frames within the last second, and either larger than
 *    the owner, or the owner is down to fewer than 5 in the last second;
 *  - the owner has been silent for 2 seconds, which the reader calls stale.
 *
 * So a large window that is nearly idle never takes the file from a game, and
 * loses it to one. The two rates differ so that a slow game does not lose and
 * regain the file all the time. A steady window brings its last frames along,
 * so there is a rate at once. A new process clears the ring first, so its
 * frames never mix with the previous one's.
 *
 * Written from the Vulkan specification and the loader's documentation
 * (LoaderLayerInterface.md).
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <vulkan/vulkan.h>
#include <vulkan/vk_layer.h>

#define EXPORT __attribute__((visibility("default")))
#define FILE_SIZE 4096
#define FILE_MAGIC 0x52464246u /* "FBFR" */
#define FILE_VERSION 1u
#define RING 256u
#define SECOND_NS 1000000000ull
#define SILENT_NS (2 * SECOND_NS)
#define STEADY 10u /* frames in a second to take over with */
#define KEEP 5u    /* and to keep the file with */

struct frames_file {
    uint32_t magic;
    uint32_t version;
    _Atomic uint64_t total;
    _Atomic uint32_t pid;
    _Atomic uint32_t next;
    _Atomic uint64_t owner;
    uint8_t reserved[32];
    _Atomic uint64_t ring[RING];
};
_Static_assert(offsetof(struct frames_file, total) == 8, "total");
_Static_assert(offsetof(struct frames_file, pid) == 16, "pid");
_Static_assert(offsetof(struct frames_file, next) == 20, "next");
_Static_assert(offsetof(struct frames_file, owner) == 24, "owner");
_Static_assert(offsetof(struct frames_file, ring) == 64, "ring");
_Static_assert(__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "little endian");

/*
 * Lists only grow and nodes are never freed, only reused, so a lookup needs
 * no lock. A handle cannot be destroyed while a call using it runs (the
 * Vulkan rules for external synchronization), so a node that matches is not
 * changing.
 */
struct instance_node {
    struct instance_node *link;
    _Atomic uintptr_t key; /* 0: free, 1: being filled */
    VkInstance handle;
    PFN_vkGetInstanceProcAddr gipa;
    PFN_vkDestroyInstance destroy;
};

struct device_node {
    struct device_node *link;
    _Atomic uintptr_t key;
    PFN_vkGetDeviceProcAddr gdpa;
    PFN_vkDestroyDevice destroy;
    PFN_vkCreateSwapchainKHR create_swapchain;
    PFN_vkDestroySwapchainKHR destroy_swapchain;
    PFN_vkQueuePresentKHR present;
};

struct swapchain_node {
    struct swapchain_node *link;
    _Atomic uintptr_t key; /* its device's */
    _Atomic uint64_t handle;
    _Atomic uint32_t id;
    /* Its last presents while it does not own the file. Only touched while
     * presenting it, which Vulkan allows one thread at a time. */
    uint32_t seen;
    uint64_t recent[STEADY];
};

static struct instance_node *_Atomic instances;
static struct device_node *_Atomic devices;
static struct swapchain_node *_Atomic swapchains;
static struct frames_file *_Atomic frames;
static _Atomic uint32_t serial;

/* The loader's dispatch table pointer: the same for a device and its queues,
 * and for an instance and its physical devices. */
static uintptr_t key_of(const void *dispatchable)
{
    return *(const uintptr_t *)dispatchable;
}

#define FIND(list, want)                                                       \
    __extension__({                                                            \
        __typeof__(atomic_load(&(list))) n_ = atomic_load(&(list));            \
        while (n_ && atomic_load_explicit(&n_->key, memory_order_acquire) != (want)) \
            n_ = n_->link;                                                     \
        n_;                                                                    \
    })

/* A free node, or a new one, with key 1. NULL when out of memory. */
#define CLAIM(list)                                                            \
    __extension__({                                                            \
        __typeof__(atomic_load(&(list))) c_ = atomic_load(&(list));            \
        while (c_) {                                                           \
            uintptr_t free_ = 0;                                               \
            if (atomic_compare_exchange_strong(&c_->key, &free_, 1))           \
                break;                                                         \
            c_ = c_->link;                                                     \
        }                                                                      \
        if (!c_ && (c_ = calloc(1, sizeof(*c_)))) {                            \
            atomic_store(&c_->key, 1);                                         \
            c_->link = atomic_load(&(list));                                   \
            while (!atomic_compare_exchange_weak(&(list), &c_->link, c_)) {}   \
        }                                                                      \
        c_;                                                                    \
    })

/* --- the file ------------------------------------------------------------ */

static struct frames_file *map_frames(void)
{
    const char *dir = secure_getenv("FERESTRE_BAR_DIR");
    char path[PATH_MAX];
    struct statx st;
    struct frames_file *file = NULL;
    int fd, len;

    if (!dir || dir[0] != '/')
        return NULL;
    len = snprintf(path, sizeof(path), "%s/frames", dir);
    if (len < 0 || (size_t)len >= sizeof(path))
        return NULL;
    fd = open(path, O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0)
        return NULL;
    /* statx rather than fstat, whose symbol in a new glibc is missing from an
     * older one. */
    if (!statx(fd, "", AT_EMPTY_PATH, STATX_TYPE | STATX_UID | STATX_SIZE, &st) &&
        S_ISREG(st.stx_mode) && st.stx_uid == geteuid() && st.stx_size == FILE_SIZE) {
        file = mmap(NULL, FILE_SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (file == MAP_FAILED)
            file = NULL;
    }
    close(fd);
    if (file && (file->magic != FILE_MAGIC || file->version != FILE_VERSION)) {
        munmap(file, FILE_SIZE);
        file = NULL;
    }
    return file;
}

/* Called for each new instance, before any present can happen. */
static void open_frames(void)
{
    struct frames_file *none = NULL, *file;

    if (atomic_load(&frames) || !(file = map_frames()))
        return;
    if (!atomic_compare_exchange_strong(&frames, &none, file))
        munmap(file, FILE_SIZE);
}

/*
 * An owner is a pid, and an id for the swapchain in it: a serial number, and
 * the window's area in units of 256 pixels to compare sizes by.
 */
static uint32_t make_id(VkExtent2D extent)
{
    uint64_t area = (uint64_t)extent.width * extent.height / 256;

    if (area < 1)
        area = 1;
    if (area > 0xffffff)
        area = 0xffffff;
    return atomic_fetch_add(&serial, 1) << 24 | (uint32_t)area;
}

static uint32_t area_of(uint64_t id)
{
    return id & 0xffffff;
}

/* getpid() each time, not a saved one: a forked child inherits this memory. */
static uint64_t owner_of(uint32_t id)
{
    return (uint64_t)(uint32_t)getpid() << 32 | id;
}

/* Whether the owner's last KEEP frames were within a second. */
static int owner_is_steady(struct frames_file *file, uint64_t total, uint64_t now)
{
    uint64_t time = atomic_load_explicit(&file->ring[(total - KEEP) % RING], memory_order_relaxed);

    return time && (now <= time || now - time <= SECOND_NS);
}

/* Remember a present of a window that does not own the file. Returns whether
 * its last STEADY ones were within a second. */
static int is_steady(struct swapchain_node *window, uint64_t now)
{
    uint64_t first;

    if (!window)
        return 0;
    window->recent[window->seen++ % STEADY] = now;
    if (window->seen < STEADY)
        return 0;
    first = window->recent[window->seen % STEADY];
    /* Keep the count small; only its place in the array matters now. */
    if (window->seen >= 2 * STEADY)
        window->seen -= STEADY;
    return now - first <= SECOND_NS;
}

static int take_over(struct frames_file *file, struct swapchain_node *window, uint64_t owner,
                     uint64_t self, uint64_t now)
{
    uint32_t pid = self >> 32;
    int steady = is_steady(window, now);

    if (owner) {
        uint64_t total = atomic_load_explicit(&file->total, memory_order_acquire);
        uint64_t last = atomic_load_explicit(&file->ring[(total - 1) % RING], memory_order_relaxed);
        int silent = now > last && now - last >= SILENT_NS;
        int better = steady && (area_of(self) > area_of(owner) ||
                                !owner_is_steady(file, total, now));

        if (!silent && !better)
            return 0;
    }
    if (!atomic_compare_exchange_strong(&file->owner, &owner, self))
        return 0;
    if (atomic_load(&file->pid) != pid) {
        for (uint32_t i = 0; i < RING; i++)
            atomic_store_explicit(&file->ring[i], 0, memory_order_relaxed);
        atomic_store_explicit(&file->pid, pid, memory_order_release);
    }
    /* All but the present frame, which record() adds. In the same process
     * they are older than the previous window's last, where a reader stops. */
    if (steady) {
        uint64_t total = atomic_load_explicit(&file->total, memory_order_relaxed);
        for (uint32_t i = 0; i < STEADY - 1; i++)
            atomic_store_explicit(&file->ring[(total + i) % RING],
                                  window->recent[(window->seen + i) % STEADY],
                                  memory_order_relaxed);
        atomic_fetch_add_explicit(&file->total, STEADY - 1, memory_order_release);
    }
    /* They are in the file now, and must not be added again. */
    if (window)
        window->seen = 0;
    return 1;
}

static void record(struct frames_file *file, struct swapchain_node *window, uint32_t id)
{
    uint64_t self = owner_of(id), owner, total, now;
    struct timespec ts;

    clock_gettime(CLOCK_MONOTONIC, &ts);
    now = (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
    owner = atomic_load_explicit(&file->owner, memory_order_acquire);
    if (owner != self && !take_over(file, window, owner, self, now))
        return;
    /* Only the owner gets here, and Vulkan allows one present of a swapchain
     * at a time. The total goes last: a reader that sees it sees the frame. */
    total = atomic_load_explicit(&file->total, memory_order_relaxed);
    atomic_store_explicit(&file->ring[total % RING], now, memory_order_relaxed);
    atomic_store_explicit(&file->next, (uint32_t)((total + 1) % RING), memory_order_relaxed);
    atomic_fetch_add_explicit(&file->total, 1, memory_order_release);
}

/* --- swapchains ---------------------------------------------------------- */

static struct swapchain_node *find_swapchain(uintptr_t device, VkSwapchainKHR handle)
{
    struct swapchain_node *node = atomic_load(&swapchains);

    while (node && (atomic_load_explicit(&node->key, memory_order_acquire) != device ||
                    atomic_load_explicit(&node->handle, memory_order_relaxed) != (uint64_t)handle))
        node = node->link;
    return node;
}

/* Let the next window to present have the file. */
static void forget_swapchain(struct swapchain_node *node)
{
    struct frames_file *file = atomic_load(&frames);
    uint64_t owner = owner_of(atomic_load(&node->id));

    atomic_store(&node->key, 0);
    if (file)
        atomic_compare_exchange_strong(&file->owner, &owner, 0);
}

static VKAPI_ATTR VkResult VKAPI_CALL layer_CreateSwapchainKHR(VkDevice device,
        const VkSwapchainCreateInfoKHR *info, const VkAllocationCallbacks *allocator,
        VkSwapchainKHR *swapchain)
{
    uintptr_t key = key_of(device);
    struct device_node *next = FIND(devices, key);
    struct frames_file *file = atomic_load(&frames);
    struct swapchain_node *node, *old;
    VkResult result;

    if (!next)
        return VK_ERROR_INITIALIZATION_FAILED;
    result = next->create_swapchain(device, info, allocator, swapchain);
    /* Out of memory costs only this window's size, see record(). */
    if (result != VK_SUCCESS || !(node = CLAIM(swapchains)))
        return result;
    node->seen = 0;
    atomic_store(&node->id, make_id(info->imageExtent));
    atomic_store(&node->handle, (uint64_t)*swapchain);
    atomic_store_explicit(&node->key, key, memory_order_release);
    /* A resized window goes on where it was. */
    if (file && info->oldSwapchain && (old = find_swapchain(key, info->oldSwapchain))) {
        uint64_t owner = owner_of(atomic_load(&old->id));
        atomic_compare_exchange_strong(&file->owner, &owner, owner_of(atomic_load(&node->id)));
    }
    return result;
}

static VKAPI_ATTR void VKAPI_CALL layer_DestroySwapchainKHR(VkDevice device,
        VkSwapchainKHR swapchain, const VkAllocationCallbacks *allocator)
{
    uintptr_t key = key_of(device);
    struct device_node *next = FIND(devices, key);
    struct swapchain_node *node = swapchain ? find_swapchain(key, swapchain) : NULL;

    /* First, as the driver may give the same handle out again at once. */
    if (node)
        forget_swapchain(node);
    if (next)
        next->destroy_swapchain(device, swapchain, allocator);
}

/* One present is one frame, whatever number of windows it updates: the
 * largest one's. NULL when none of them is known. */
static struct swapchain_node *presented(uintptr_t key, const VkPresentInfoKHR *info)
{
    struct swapchain_node *best = NULL;

    for (uint32_t i = 0; i < info->swapchainCount; i++) {
        struct swapchain_node *node = find_swapchain(key, info->pSwapchains[i]);
        if (node && (!best || area_of(atomic_load(&node->id)) > area_of(atomic_load(&best->id))))
            best = node;
    }
    return best;
}

static VKAPI_ATTR VkResult VKAPI_CALL layer_QueuePresentKHR(VkQueue queue,
        const VkPresentInfoKHR *info)
{
    uintptr_t key = key_of(queue);
    struct device_node *next = FIND(devices, key);
    struct frames_file *file = atomic_load_explicit(&frames, memory_order_acquire);
    struct swapchain_node *window;
    VkResult result;

    if (!next)
        return VK_ERROR_INITIALIZATION_FAILED;
    window = presented(key, info);
    result = next->present(queue, info);
    if (file && (result == VK_SUCCESS || result == VK_SUBOPTIMAL_KHR))
        record(file, window, window ? atomic_load_explicit(&window->id, memory_order_relaxed) : 1);
    return result;
}

/* --- instances and devices ----------------------------------------------- */

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL layer_GetInstanceProcAddr(VkInstance, const char *);
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL layer_GetDeviceProcAddr(VkDevice, const char *);

/* This layer's place in the loader's chain. */
#define CHAIN_LINK(type, stype, info)                                          \
    __extension__({                                                            \
        type *i_ = (type *)(info)->pNext;                                      \
        while (i_ && (i_->sType != (stype) || i_->function != VK_LAYER_LINK_INFO)) \
            i_ = (type *)i_->pNext;                                            \
        i_;                                                                    \
    })

static VKAPI_ATTR VkResult VKAPI_CALL layer_CreateInstance(const VkInstanceCreateInfo *info,
        const VkAllocationCallbacks *allocator, VkInstance *instance)
{
    VkLayerInstanceCreateInfo *chain =
        CHAIN_LINK(VkLayerInstanceCreateInfo, VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO, info);
    PFN_vkGetInstanceProcAddr gipa;
    PFN_vkCreateInstance create;
    struct instance_node *node;
    VkResult result;

    if (!chain || !chain->u.pLayerInfo)
        return VK_ERROR_INITIALIZATION_FAILED;
    gipa = chain->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    chain->u.pLayerInfo = chain->u.pLayerInfo->pNext;
    create = (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
    if (!create)
        return VK_ERROR_INITIALIZATION_FAILED;
    if (!(node = CLAIM(instances)))
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    result = create(info, allocator, instance);
    if (result != VK_SUCCESS) {
        atomic_store(&node->key, 0);
        return result;
    }
    open_frames();
    node->handle = *instance;
    node->gipa = gipa;
    node->destroy = (PFN_vkDestroyInstance)gipa(*instance, "vkDestroyInstance");
    atomic_store_explicit(&node->key, key_of(*instance), memory_order_release);
    return result;
}

static VKAPI_ATTR void VKAPI_CALL layer_DestroyInstance(VkInstance instance,
        const VkAllocationCallbacks *allocator)
{
    struct instance_node *node = instance ? FIND(instances, key_of(instance)) : NULL;
    PFN_vkDestroyInstance destroy;

    if (!node)
        return;
    destroy = node->destroy;
    atomic_store(&node->key, 0);
    if (destroy)
        destroy(instance, allocator);
}

static VKAPI_ATTR VkResult VKAPI_CALL layer_CreateDevice(VkPhysicalDevice physical,
        const VkDeviceCreateInfo *info, const VkAllocationCallbacks *allocator, VkDevice *device)
{
    VkLayerDeviceCreateInfo *chain =
        CHAIN_LINK(VkLayerDeviceCreateInfo, VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO, info);
    struct instance_node *instance = FIND(instances, key_of(physical));
    PFN_vkGetInstanceProcAddr gipa;
    PFN_vkGetDeviceProcAddr gdpa;
    PFN_vkCreateDevice create;
    struct device_node *node;
    VkResult result;

    if (!chain || !chain->u.pLayerInfo)
        return VK_ERROR_INITIALIZATION_FAILED;
    gipa = chain->u.pLayerInfo->pfnNextGetInstanceProcAddr;
    gdpa = chain->u.pLayerInfo->pfnNextGetDeviceProcAddr;
    chain->u.pLayerInfo = chain->u.pLayerInfo->pNext;
    create = (PFN_vkCreateDevice)gipa(instance ? instance->handle : NULL, "vkCreateDevice");
    if (!create)
        return VK_ERROR_INITIALIZATION_FAILED;
    if (!(node = CLAIM(devices)))
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    result = create(physical, info, allocator, device);
    if (result != VK_SUCCESS) {
        atomic_store(&node->key, 0);
        return result;
    }
    node->gdpa = gdpa;
    node->destroy = (PFN_vkDestroyDevice)gdpa(*device, "vkDestroyDevice");
    node->create_swapchain = (PFN_vkCreateSwapchainKHR)gdpa(*device, "vkCreateSwapchainKHR");
    node->destroy_swapchain = (PFN_vkDestroySwapchainKHR)gdpa(*device, "vkDestroySwapchainKHR");
    node->present = (PFN_vkQueuePresentKHR)gdpa(*device, "vkQueuePresentKHR");
    atomic_store_explicit(&node->key, key_of(*device), memory_order_release);
    return result;
}

static VKAPI_ATTR void VKAPI_CALL layer_DestroyDevice(VkDevice device,
        const VkAllocationCallbacks *allocator)
{
    uintptr_t key = device ? key_of(device) : 0;
    struct device_node *node = device ? FIND(devices, key) : NULL;
    PFN_vkDestroyDevice destroy;

    if (!node)
        return;
    for (struct swapchain_node *s = atomic_load(&swapchains); s; s = s->link)
        if (atomic_load(&s->key) == key)
            forget_swapchain(s);
    destroy = node->destroy;
    /* First, as the next device may get the same dispatch table address. */
    atomic_store(&node->key, 0);
    if (destroy)
        destroy(device, allocator);
}

/* --- lookups ------------------------------------------------------------- */

#define HOOK(function) { "vk" #function, (PFN_vkVoidFunction)layer_##function }
struct hook {
    const char *name;
    PFN_vkVoidFunction function;
};

static const struct hook global_hooks[] = {
    HOOK(GetInstanceProcAddr), HOOK(CreateInstance), HOOK(DestroyInstance),
    HOOK(CreateDevice), HOOK(GetDeviceProcAddr), HOOK(DestroyDevice),
};
/* Only with a file to write to, and where the device has the function. */
static const struct hook frame_hooks[] = {
    HOOK(QueuePresentKHR), HOOK(CreateSwapchainKHR), HOOK(DestroySwapchainKHR),
};

#define HOOKED(hooks, want)                                                    \
    __extension__({                                                            \
        PFN_vkVoidFunction f_ = NULL;                                          \
        for (size_t i_ = 0; !f_ && i_ < sizeof(hooks) / sizeof((hooks)[0]); i_++) \
            if (!strcmp((hooks)[i_].name, (want)))                             \
                f_ = (hooks)[i_].function;                                     \
        f_;                                                                    \
    })

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL layer_GetDeviceProcAddr(VkDevice device,
        const char *name)
{
    struct device_node *node;
    PFN_vkVoidFunction next, ours;

    if (!strcmp(name, "vkGetDeviceProcAddr"))
        return (PFN_vkVoidFunction)layer_GetDeviceProcAddr;
    if (!strcmp(name, "vkDestroyDevice"))
        return (PFN_vkVoidFunction)layer_DestroyDevice;
    if (!device || !(node = FIND(devices, key_of(device))))
        return NULL;
    next = node->gdpa(device, name);
    ours = next && atomic_load(&frames) ? HOOKED(frame_hooks, name) : NULL;
    return ours ? ours : next;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL layer_GetInstanceProcAddr(VkInstance instance,
        const char *name)
{
    PFN_vkVoidFunction next, ours = HOOKED(global_hooks, name);
    struct instance_node *node;

    if (ours)
        return ours;
    if (!instance || !(node = FIND(instances, key_of(instance))))
        return NULL;
    next = node->gipa(instance, name);
    ours = next && atomic_load(&frames) ? HOOKED(frame_hooks, name) : NULL;
    return ours ? ours : next;
}

EXPORT VKAPI_ATTR VkResult VKAPI_CALL vkNegotiateLoaderLayerInterfaceVersion(
        VkNegotiateLayerInterface *interface)
{
    if (!interface || interface->sType != LAYER_NEGOTIATE_INTERFACE_STRUCT ||
        interface->loaderLayerInterfaceVersion < 2)
        return VK_ERROR_INITIALIZATION_FAILED;
    interface->loaderLayerInterfaceVersion = 2;
    interface->pfnGetInstanceProcAddr = layer_GetInstanceProcAddr;
    interface->pfnGetDeviceProcAddr = layer_GetDeviceProcAddr;
    interface->pfnGetPhysicalDeviceProcAddr = NULL;
    return VK_SUCCESS;
}
