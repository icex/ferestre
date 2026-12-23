/*
 * The frame counter layer against a stand-in loader and driver: no GPU, no
 * display, and results a real driver does not give on demand.
 *
 *   frames_layer_mock LAYER.so DIR        DIR is empty and private
 *
 * Built and run by tests/run-frames-layer-tests.py. Exits 0 if every check
 * passed. Needs -rdynamic, so that the layer reads this program's clock: the
 * checks that depend on time do not wait, nor fail on a busy machine.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include <vulkan/vulkan.h>
#include <vulkan/vk_layer.h>

static int failures;
#define CHECK(ok, ...)                                                         \
    do {                                                                       \
        int ok_ = !!(ok);                                                      \
        if (!ok_)                                                              \
            failures++;                                                        \
        printf("%s ", ok_ ? "ok  " : "FAIL");                                  \
        printf(__VA_ARGS__);                                                   \
        printf("\n");                                                          \
    } while (0)

/* --- the clock ----------------------------------------------------------- */

/* Shared with forked children. `at`, when set, is the time, standing still. */
static struct { uint64_t at, ahead; } *clock_page;

int clock_gettime(clockid_t id, struct timespec *t)
{
    static int (*real)(clockid_t, struct timespec *);
    int result;

    if (!real)
        real = (int (*)(clockid_t, struct timespec *))dlsym(RTLD_NEXT, "clock_gettime");
    result = real(id, t);
    if (!result && clock_page && id == CLOCK_MONOTONIC) {
        uint64_t time = t->tv_sec * 1000000000ull + t->tv_nsec + clock_page->ahead;
        if (clock_page->at)
            time = clock_page->at;
        t->tv_sec = time / 1000000000ull;
        t->tv_nsec = time % 1000000000ull;
    }
    return result;
}

static uint64_t now(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000000ull + t.tv_nsec;
}
#define MS 1000000ull
static void stop_clock(void) { clock_page->at = now(); }
static void pass(uint64_t ns) { clock_page->at += ns; }
static void start_clock(void)
{
    uint64_t at = clock_page->at;
    clock_page->at = 0;
    clock_page->ahead += at - now();
}

/* --- a driver ------------------------------------------------------------ */

/* The first word of a dispatchable object is its loader dispatch table. */
struct object {
    void *table;
};
static struct object instance_object = { &instance_object };
static struct object physical_object = { &instance_object };
#define DEVICES 80
static struct object device_objects[DEVICES], queue_objects[DEVICES];
static int devices_made;
static int with_swapchain = 1;
static uint64_t next_handle = 0x1000;
static uint64_t driver_presents;
static __thread VkResult next_result = VK_SUCCESS;

static VKAPI_ATTR VkResult VKAPI_CALL drv_CreateInstance(const VkInstanceCreateInfo *i,
        const VkAllocationCallbacks *a, VkInstance *out)
{
    (void)i, (void)a;
    *out = (VkInstance)&instance_object;
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL drv_DestroyInstance(VkInstance i, const VkAllocationCallbacks *a)
{
    (void)i, (void)a;
}
static VKAPI_ATTR VkResult VKAPI_CALL drv_CreateDevice(VkPhysicalDevice p,
        const VkDeviceCreateInfo *i, const VkAllocationCallbacks *a, VkDevice *out)
{
    int n = devices_made++;

    (void)p, (void)i, (void)a;
    device_objects[n].table = queue_objects[n].table = &device_objects[n];
    *out = (VkDevice)&device_objects[n];
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL drv_DestroyDevice(VkDevice d, const VkAllocationCallbacks *a)
{
    (void)d, (void)a;
}
static VKAPI_ATTR VkResult VKAPI_CALL drv_CreateSwapchainKHR(VkDevice d,
        const VkSwapchainCreateInfoKHR *i, const VkAllocationCallbacks *a, VkSwapchainKHR *out)
{
    (void)d, (void)i, (void)a;
    *out = (VkSwapchainKHR)__atomic_fetch_add(&next_handle, 1, __ATOMIC_RELAXED);
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL drv_DestroySwapchainKHR(VkDevice d, VkSwapchainKHR s,
        const VkAllocationCallbacks *a)
{
    (void)d, (void)s, (void)a;
}
static VKAPI_ATTR VkResult VKAPI_CALL drv_QueuePresentKHR(VkQueue q, const VkPresentInfoKHR *i)
{
    (void)q, (void)i;
    __atomic_fetch_add(&driver_presents, 1, __ATOMIC_RELAXED);
    return next_result;
}
static VKAPI_ATTR VkResult VKAPI_CALL drv_QueueWaitIdle(VkQueue q)
{
    (void)q;
    return VK_SUCCESS;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL drv_gdpa(VkDevice d, const char *name)
{
    (void)d;
#define FN(f) if (!strcmp(name, "vk" #f)) return (PFN_vkVoidFunction)drv_##f
    FN(DestroyDevice);
    FN(QueueWaitIdle);
    if (with_swapchain) {
        FN(CreateSwapchainKHR);
        FN(DestroySwapchainKHR);
        FN(QueuePresentKHR);
    }
    return NULL;
}
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL drv_gipa(VkInstance i, const char *name)
{
    FN(CreateInstance);
    if (!i)
        return NULL;
    FN(DestroyInstance);
    FN(CreateDevice);
    return drv_gdpa(NULL, name);
}

/* --- a loader ------------------------------------------------------------ */

static VkNegotiateLayerInterface layer = { .sType = LAYER_NEGOTIATE_INTERFACE_STRUCT,
                                           .loaderLayerInterfaceVersion = 2 };
static VkInstance instance;

struct device {
    VkDevice handle;
    VkQueue queue;
    PFN_vkCreateSwapchainKHR create;
    PFN_vkDestroySwapchainKHR destroy;
    PFN_vkQueuePresentKHR present;
    PFN_vkDestroyDevice destroy_device;
};

static void make_instance(void)
{
    VkLayerInstanceLink link = { .pfnNextGetInstanceProcAddr = drv_gipa };
    VkLayerInstanceCreateInfo chain = { .sType = VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO,
                                        .function = VK_LAYER_LINK_INFO,
                                        .u.pLayerInfo = &link };
    VkInstanceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pNext = &chain };
    PFN_vkCreateInstance create =
        (PFN_vkCreateInstance)layer.pfnGetInstanceProcAddr(NULL, "vkCreateInstance");

    if (create(&info, NULL, &instance) != VK_SUCCESS)
        abort();
}

static void drop_instance(void)
{
    ((PFN_vkDestroyInstance)layer.pfnGetInstanceProcAddr(instance, "vkDestroyInstance"))(instance,
                                                                                        NULL);
}

static struct device make_device(void)
{
    VkLayerDeviceLink link = { .pfnNextGetInstanceProcAddr = drv_gipa,
                               .pfnNextGetDeviceProcAddr = drv_gdpa };
    VkLayerDeviceCreateInfo chain = { .sType = VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO,
                                      .function = VK_LAYER_LINK_INFO,
                                      .u.pLayerInfo = &link };
    VkDeviceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &chain };
    PFN_vkCreateDevice create =
        (PFN_vkCreateDevice)layer.pfnGetInstanceProcAddr(instance, "vkCreateDevice");
    struct device d;

    if (create((VkPhysicalDevice)&physical_object, &info, NULL, &d.handle) != VK_SUCCESS)
        abort();
    d.queue = (VkQueue)&queue_objects[(struct object *)d.handle - device_objects];
#define DEV(field, name) d.field = (void *)layer.pfnGetDeviceProcAddr(d.handle, name)
    DEV(create, "vkCreateSwapchainKHR");
    DEV(destroy, "vkDestroySwapchainKHR");
    DEV(present, "vkQueuePresentKHR");
    DEV(destroy_device, "vkDestroyDevice");
    return d;
}

static VkSwapchainKHR make_window(struct device *d, uint32_t w, uint32_t h, VkSwapchainKHR old)
{
    VkSwapchainCreateInfoKHR info = { .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
                                      .imageExtent = { w, h },
                                      .oldSwapchain = old };
    VkSwapchainKHR out = VK_NULL_HANDLE;

    if (d->create(d->handle, &info, NULL, &out) != VK_SUCCESS)
        abort();
    return out;
}

static VkResult present(struct device *d, VkSwapchainKHR window, VkResult result)
{
    uint32_t image = 0;
    VkPresentInfoKHR info = { .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
                              .swapchainCount = 1,
                              .pSwapchains = &window,
                              .pImageIndices = &image };
    next_result = result;
    return d->present(d->queue, &info);
}

/* --- the file ------------------------------------------------------------ */

static char dir[3000], path[3100];
static volatile uint8_t *file;
static uint64_t total(void) { return __atomic_load_n((uint64_t *)(file + 8), __ATOMIC_ACQUIRE); }
static uint32_t pid(void) { return *(volatile uint32_t *)(file + 16); }
static uint32_t next_slot(void) { return *(volatile uint32_t *)(file + 20); }
static uint64_t slot(uint64_t n) { return ((volatile uint64_t *)(file + 64))[n % 256]; }

static void write_file(uint32_t magic, uint32_t version, off_t size, mode_t mode)
{
    uint32_t head[2] = { magic, version };
    int fd;

    unlink(path);
    fd = open(path, O_RDWR | O_CREAT | O_EXCL, mode);
    if (fd < 0 || ftruncate(fd, size) || pwrite(fd, head, 8, 0) != 8)
        abort();
    close(fd);
}
#define GOOD 0x52464246u, 1, 4096, 0600

/* Whether the layer hooks presents with the file as it is, in a new process. */
static int hooked(void)
{
    int status;
    pid_t child = fork();

    if (!child) {
        make_instance();
        struct device d = make_device();
        int hook = d.present != drv_QueuePresentKHR;
        /* Still usable either way. */
        VkSwapchainKHR w = make_window(&d, 640, 480, VK_NULL_HANDLE);
        if (present(&d, w, VK_SUCCESS) != VK_SUCCESS || driver_presents != 1)
            _exit(9);
        d.destroy_device(d.handle, NULL);
        drop_instance();
        _exit(hook);
    }
    waitpid(child, &status, 0);
    return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

struct work {
    struct device *device;
    VkSwapchainKHR window;
    int count;
};
static void *work(void *arg)
{
    struct work *w = arg;
    for (int i = 0; i < w->count; i++)
        present(w->device, w->window, VK_SUCCESS);
    return NULL;
}

/* --- two processes, each with a window presenting at its own rate -------- */

struct player {
    uint32_t width, height;
    double hz, from, until; /* seconds */
    pid_t pid;
    int ask, answer;
    uint64_t presents;
};

static void start_player(struct player *p)
{
    int ask[2], answer[2];
    char byte;

    if (pipe2(ask, O_CLOEXEC) || pipe2(answer, O_CLOEXEC))
        abort();
    p->presents = 0;
    p->pid = fork();
    if (!p->pid) {
        close(ask[1]);
        struct device d = make_device();
        VkSwapchainKHR w = make_window(&d, p->width, p->height, VK_NULL_HANDLE);
        while (read(ask[0], &byte, 1) == 1) {
            present(&d, w, VK_SUCCESS);
            if (write(answer[1], &byte, 1) != 1)
                break;
        }
        _exit(0); /* without destroying anything, as a crash does */
    }
    close(ask[0]);
    close(answer[1]);
    p->ask = ask[1];
    p->answer = answer[0];
}

/*
 * Let both present until `seconds`, on a clock that only moves from one
 * present to the next. Returns after how many presents, from `settled` on,
 * the file was not `want`'s. *changes: how often it changed hands after that.
 */
static int play(struct player *a, struct player *b, struct player *want, double settled,
                double seconds, int *changes)
{
    struct player *both[2] = { a, b };
    double due[2] = { a->from, b->from };
    uint64_t start;
    uint32_t last = 0;
    int wrong = 0;
    char byte = 0;

    memset((void *)(file + 8), 0, 4096 - 8);
    start_player(a);
    start_player(b);
    stop_clock();
    start = clock_page->at;
    *changes = 0;
    for (;;) {
        int i = due[1] < due[0];
        struct player *p = both[i];
        double time = due[i];
        if (time >= seconds)
            break;
        clock_page->at = start + (uint64_t)(time * 1e9);
        if (write(p->ask, &byte, 1) != 1 || read(p->answer, &byte, 1) != 1)
            abort();
        p->presents++;
        due[i] += 1 / p->hz;
        if (p->until && due[i] >= p->until)
            due[i] = seconds;
        if (time >= settled) {
            wrong += pid() != (uint32_t)want->pid;
            *changes += last && pid() != last;
            last = pid();
        }
    }
    start_clock();
    for (int i = 0; i < 2; i++) {
        close(both[i]->ask);
        close(both[i]->answer);
    }
    /* Both are closed first, as the second one inherited the first's. */
    waitpid(a->pid, NULL, 0);
    waitpid(b->pid, NULL, 0);
    return wrong;
}

static void two_rates(void)
{
    int wrong, changes;
    const double slow[] = { 0.4, 0.8, 1.25, 4 };

    for (int i = 0; i < 4; i++) {
        struct player game = { .width = 640, .height = 360, .hz = 60 };
        struct player idle = { .width = 1280, .height = 720, .hz = slow[i], .from = 1.01 };
        wrong = play(&game, &idle, &game, 0, 20, &changes);
        CHECK(!wrong && total() == game.presents && slot(total() - 256),
              "a larger window at %.2f Hz never takes the file from a game at 60: "
              "%d times, %llu counted of %llu", slow[i], wrong, (unsigned long long)total(),
              (unsigned long long)game.presents);
        game.from = 3.01;
        idle.from = 0;
        wrong = play(&idle, &game, &game, 3.01 + 10 / 60., 20, &changes);
        CHECK(!wrong, "and loses it to the game's tenth frame when it was first: %d", wrong);
    }
    {
        struct player game = { .width = 1280, .height = 720, .hz = 30 };
        struct player helper = { .width = 640, .height = 360, .hz = 240 };
        wrong = play(&helper, &game, &game, 1, 20, &changes);
        CHECK(!wrong, "a larger window at 30 Hz keeps the file beside a smaller one at 240: %d",
              wrong);
        game.hz = 7;
        helper.from = 1.01;
        wrong = play(&game, &helper, &game, 0, 20, &changes);
        CHECK(!wrong, "and at 7 Hz, once it has it: %d", wrong);
        game.hz = 60;
        game.until = 5;
        helper.hz = 20;
        wrong = play(&game, &helper, &helper, 6, 20, &changes);
        CHECK(!wrong, "a second after it crashed, the smaller one has it: %d", wrong);
    }
    {
        struct player one = { .width = 1280, .height = 720, .hz = 0.8 };
        struct player two = { .width = 640, .height = 360, .hz = 0.9, .from = 0.3 };
        wrong = play(&one, &two, &one, 0, 60, &changes);
        CHECK(!wrong && !changes, "two nearly idle windows do not take turns: %d changes", changes);
    }
}

int main(int argc, char **argv)
{
    PFN_vkNegotiateLoaderLayerInterfaceVersion negotiate;
    void *library;

    if (argc != 3)
        return 2;
    clock_page = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (clock_page == MAP_FAILED)
        return 1;
    snprintf(dir, sizeof(dir), "%s", argv[2]);
    snprintf(path, sizeof(path), "%s/frames", dir);
    library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        printf("FAIL %s\n", dlerror());
        return 1;
    }
    negotiate = (PFN_vkNegotiateLoaderLayerInterfaceVersion)dlsym(
        library, "vkNegotiateLoaderLayerInterfaceVersion");
    CHECK(negotiate && negotiate(&layer) == VK_SUCCESS, "negotiates interface version 2");
    if (!negotiate)
        return 1;

    /* Does nothing without a valid file. */
    write_file(GOOD);
    unsetenv("FERESTRE_BAR_DIR");
    CHECK(hooked() == 0, "no FERESTRE_BAR_DIR: not hooked");
    setenv("FERESTRE_BAR_DIR", "relative", 1);
    CHECK(hooked() == 0, "relative FERESTRE_BAR_DIR: not hooked");
    setenv("FERESTRE_BAR_DIR", dir, 1);
    CHECK(hooked() == 1, "valid file: hooked");
    unlink(path);
    CHECK(hooked() == 0, "no file: not hooked");
    write_file(0x4e494246, 1, 4096, 0600);
    CHECK(hooked() == 0, "wrong magic: not hooked");
    write_file(0x52464246, 2, 4096, 0600);
    CHECK(hooked() == 0, "other version: not hooked");
    write_file(0x52464246, 1, 4095, 0600);
    CHECK(hooked() == 0, "short file: not hooked");
    write_file(0x52464246, 1, 4096, 0400);
    if (geteuid())
        CHECK(hooked() == 0, "read-only file: not hooked");
    unlink(path);
    if (mkfifo(path, 0600) == 0)
        CHECK(hooked() == 0, "a pipe: not hooked, and does not hang");
    unlink(path);
    {
        char real[3200];
        snprintf(real, sizeof(real), "%s/real", dir);
        write_file(GOOD);
        if (rename(path, real) || symlink(real, path))
            abort();
        CHECK(hooked() == 0, "a link: not hooked");
        unlink(real);
    }

    /* From here on this process has the file. */
    write_file(GOOD);
    int fd = open(path, O_RDWR);
    file = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (file == MAP_FAILED)
        abort();
    make_instance();

    with_swapchain = 0;
    struct device compute = make_device();
    CHECK(!compute.present && !compute.create, "a device without swapchains does not gain them");
    CHECK((void *)layer.pfnGetDeviceProcAddr(compute.handle, "vkQueueWaitIdle") ==
              (void *)drv_QueueWaitIdle, "other functions are the driver's own");
    CHECK(!layer.pfnGetDeviceProcAddr(compute.handle, "vkNoSuchThing"), "unknown stays unknown");
    with_swapchain = 1;

    struct device a = make_device();
    VkSwapchainKHR big = make_window(&a, 1280, 720, VK_NULL_HANDLE);
    uint64_t before = now();
    for (int i = 0; i < 1000; i++)
        present(&a, big, VK_SUCCESS);
    uint64_t after = now();
    int ordered = slot(999) <= after && slot(744) >= before;
    for (int i = 745; i < 1000; i++)
        ordered &= slot(i) >= slot(i - 1);
    CHECK(total() == 1000 && next_slot() == 1000 % 256, "1000 presents: total %llu, next %u",
          (unsigned long long)total(), next_slot());
    CHECK(pid() == (uint32_t)getpid(), "pid");
    CHECK(ordered, "the last 256 times are in order and were taken during the presents");

    CHECK(present(&a, big, VK_SUBOPTIMAL_KHR) == VK_SUBOPTIMAL_KHR && total() == 1001,
          "VK_SUBOPTIMAL_KHR is returned and counted");
    const VkResult bad[] = { VK_ERROR_OUT_OF_DATE_KHR, VK_ERROR_DEVICE_LOST,
                             VK_ERROR_SURFACE_LOST_KHR, VK_ERROR_OUT_OF_HOST_MEMORY };
    for (int i = 0; i < 4; i++)
        CHECK(present(&a, big, bad[i]) == bad[i] && total() == 1001,
              "result %d is returned and not counted", bad[i]);

    /* Several windows. */
    struct device b = make_device();
    VkSwapchainKHR small = make_window(&b, 640, 480, VK_NULL_HANDLE);
    for (int i = 0; i < 100; i++) {
        present(&a, big, VK_SUCCESS);
        present(&b, small, VK_SUCCESS);
    }
    CHECK(total() == 1101, "a smaller window beside it is not counted: %llu",
          (unsigned long long)total());
    {
        VkSwapchainKHR both[2] = { big, make_window(&a, 320, 200, VK_NULL_HANDLE) };
        uint32_t images[2] = { 0, 0 };
        VkPresentInfoKHR info = { .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .swapchainCount = 2,
                                  .pSwapchains = both, .pImageIndices = images };
        next_result = VK_SUCCESS;
        a.present(a.queue, &info);
        CHECK(total() == 1102, "one present of two windows is one frame");
        a.destroy(a.handle, both[1], NULL);
    }
    {
        pthread_t threads[8];
        struct work jobs[8];
        struct device more[7];
        jobs[0] = (struct work){ &a, big, 100000 };
        for (int i = 1; i < 8; i++) {
            more[i - 1] = make_device();
            jobs[i] = (struct work){ &more[i - 1],
                                     make_window(&more[i - 1], 640, 360, VK_NULL_HANDLE), 100000 };
        }
        uint64_t driver = driver_presents;
        for (int i = 0; i < 8; i++)
            pthread_create(&threads[i], NULL, work, &jobs[i]);
        for (int i = 0; i < 8; i++)
            pthread_join(threads[i], NULL);
        CHECK(driver_presents - driver == 800000, "8 threads on 8 devices: every present passed on");
        /* The smaller ones go on after the big one is done, but not for a
         * second, so none may take over. */
        CHECK(total() == 101102, "and the big window's counted exactly: %llu",
              (unsigned long long)total());
    }
    /* From here on time passes only when told to. */
    stop_clock();
    pass(1100 * MS);
    VkSwapchainKHR resized = make_window(&a, 800, 600, big);
    a.destroy(a.handle, big, NULL);
    present(&b, small, VK_SUCCESS);
    present(&a, resized, VK_SUCCESS);
    CHECK(total() == 101103, "a resized window keeps its place");
    present(&b, small, VK_SUCCESS);
    CHECK(total() == 101103, "against a smaller one");
    a.destroy(a.handle, resized, NULL);
    present(&b, small, VK_SUCCESS);
    CHECK(total() == 101104, "a destroyed window hands over at once");
    VkSwapchainKHR large = make_window(&a, 1920, 1080, VK_NULL_HANDLE);
    uint64_t first = clock_page->at + 10 * MS;
    for (int i = 0; i < 9; i++) {
        pass(10 * MS);
        present(&b, small, VK_SUCCESS);
        present(&a, large, VK_SUCCESS);
    }
    CHECK(total() == 101113, "nine frames of a larger window are not enough: %llu",
          (unsigned long long)total());
    pass(10 * MS);
    present(&a, large, VK_SUCCESS);
    present(&b, small, VK_SUCCESS);
    ordered = 1;
    for (int i = 0; i < 10; i++)
        ordered &= slot(101113 + i) == first + i * 10 * MS;
    CHECK(total() == 101123 && ordered && next_slot() == 101123 % 256,
          "with the tenth it takes over, and brings them along: %llu", (unsigned long long)total());
    pass(1100 * MS);
    present(&b, small, VK_SUCCESS);
    CHECK(total() == 101123, "one frame after a second of silence does not take over");
    pass(1000 * MS);
    present(&b, small, VK_SUCCESS);
    CHECK(total() == 101124, "after two it does");
    present(&a, large, VK_SUCCESS);
    CHECK(total() == 101124, "and the larger one does not take it back with one frame");
    for (int i = 0; i < 9; i++)
        present(&a, large, VK_SUCCESS);
    CHECK(total() == 101134, "but with ten: %llu", (unsigned long long)total());

    {
        uint64_t had = total();
        VkSwapchainKHR w[2] = { make_window(&b, 2000, 1100, VK_NULL_HANDLE),
                                make_window(&b, 2100, 1200, VK_NULL_HANDLE) };
        for (int i = 0; i < 20; i++)
            present(&b, w[i / 10], VK_SUCCESS);
        b.destroy(b.handle, w[1], NULL);
        present(&b, w[0], VK_SUCCESS);
        CHECK(total() == had + 21, "a window that gets the file back does not add its frames twice: "
              "%llu", (unsigned long long)(total() - had));
        b.destroy(b.handle, w[0], NULL);
        present(&a, large, VK_SUCCESS);
    }

    /* Several processes. The child is a fork, sharing the mapping, and
     * presents as itself. */
    uint64_t start = total();
    pid_t child = fork();
    if (!child) {
        for (int i = 0; i < 50; i++)
            present(&b, small, VK_SUCCESS);
        _exit(total() != start || pid() == (uint32_t)getpid());
    }
    int status;
    waitpid(child, &status, 0);
    CHECK(status == 0, "a forked helper with a smaller window is not counted");
    child = fork();
    if (!child) {
        struct device c = make_device();
        VkSwapchainKHR w = make_window(&c, 2560, 1440, VK_NULL_HANDLE);
        for (int i = 0; i < 15; i++)
            present(&c, w, VK_SUCCESS);
        int zeros = 0;
        for (int i = 0; i < 256; i++)
            zeros += slot(i) == 0;
        _exit(total() != start + 15 || pid() != (uint32_t)getpid() || zeros != 241);
    }
    waitpid(child, &status, 0);
    CHECK(status == 0, "one with a larger window takes over, with an empty ring");
    present(&a, large, VK_SUCCESS);
    CHECK(total() == start + 15, "it is followed until it has been silent for two seconds");
    pass(2100 * MS);
    present(&a, large, VK_SUCCESS);
    CHECK(total() == start + 16 && pid() == (uint32_t)getpid(), "then the first one is again");
    start_clock();
    two_rates();

    /* The cost. The driver here does nothing, so this is the layer alone. */
    if (getenv("FRAMES_MOCK_COST")) {
        const int n = 5000000;
        uint32_t image = 0;
        VkPresentInfoKHR info = { .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .swapchainCount = 1,
                                  .pSwapchains = &large, .pImageIndices = &image };
        PFN_vkQueuePresentKHR volatile direct = drv_QueuePresentKHR, through = a.present;
        next_result = VK_SUCCESS;
        uint64_t t0 = now();
        for (int i = 0; i < n; i++)
            direct(a.queue, &info);
        uint64_t t1 = now();
        for (int i = 0; i < n; i++)
            through(a.queue, &info);
        uint64_t t2 = now();
        double cost = ((double)(t2 - t1) - (double)(t1 - t0)) / n;
        CHECK(cost < 2000, "cost of the layer: %.0f ns a present", cost);
    }
    /* More devices and windows than any game has, and reuse of the slots. */
    int alive = 1;
    while (devices_made < DEVICES) {
        struct device d = make_device();
        VkSwapchainKHR w = make_window(&d, 64, 64, VK_NULL_HANDLE);
        alive &= present(&d, w, VK_SUCCESS) == VK_SUCCESS;
        if (devices_made % 2)
            d.destroy_device(d.handle, NULL);
    }
    CHECK(alive, "%d devices", DEVICES);

    drop_instance();
    printf("%d failed\n", failures);
    return failures != 0;
}
