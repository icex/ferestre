/* For tests/suspend_linux.py: a stand-in for a game that uses Vulkan as big ones do. It has thousands of buffers, some at
 * addresses that a debugger could ask for again (these come from the other end of the addresses), and sparse resources: gigabytes of
 * addresses of which only parts have memory, some of it in two places. The driver is the system's own, and nothing is shown.
 *
 *     sparse_game SAYS MB BUFFERS
 *
 * It has MB of normal memory. At SIGUSR1 it looks at all that it has, by copies that the card makes, and writes
 * "ok N CHECKSUM CHECKSUM" to the file SAYS, or "BAD ..." for the first thing that is not as it was. */
#include <fcntl.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

#define BLOCK 65536u
#define SPARSE 4                    /* resources */
#define SPARSE_SIZE (2ull << 30)    /* of addresses, each */
#define BOUND 256                   /* blocks with memory, each */
#define STAGE (64u << 20)

static int says = 2;
static volatile sig_atomic_t asked;
static VkPhysicalDevice physical;
static VkDevice device;
static VkQueue queue;
static VkCommandBuffer commands;
static struct buffer { VkBuffer it; VkDeviceMemory memory; uint64_t size, addr; uint32_t *map; } *buffers, sparse[SPARSE], stage;
static VkDeviceMemory pool;
static uint32_t count;
static int is_strict;                   /* what has no memory reads as zeros */

static void say(const char *how, ...) {
    char line[300];
    va_list all;
    va_start(all, how);
    int size = vsnprintf(line, sizeof line - 1, how, all);
    va_end(all);
    line[size++] = '\n';
    if (write(says, line, size) < 0) _exit(9);
}
#define BAD(...) do { say("BAD " __VA_ARGS__); _exit(1); } while (0)
#define VK(what) do { VkResult got_ = what; if (got_) BAD("%s: %d", #what, got_); } while (0)

static uint32_t mix(uint32_t x) { x ^= x >> 16; x *= 0x45d9f3bu; x ^= x >> 16; x *= 0x45d9f3bu; return (x ^ x >> 16) | 1; }

static uint32_t memory_type(uint32_t allowed, VkMemoryPropertyFlags wanted) {
    VkPhysicalDeviceMemoryProperties all;
    vkGetPhysicalDeviceMemoryProperties(physical, &all);
    for (uint32_t i = 0; i < all.memoryTypeCount; i++)
        if (allowed >> i & 1 && (all.memoryTypes[i].propertyFlags & wanted) == wanted) return i;
    BAD("no memory of kind %x", wanted);
}
static VkBuffer new_buffer(uint64_t size, VkBufferCreateFlags flags) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .flags = flags, .size = size, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT |
        VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT};
    VkBuffer it;
    VK(vkCreateBuffer(device, &info, NULL, &it));
    return it;
}
static struct buffer make(uint64_t size, int is_replayable, VkMemoryPropertyFlags kind) {
    struct buffer b = {.size = size};
    b.it = new_buffer(size, is_replayable ? VK_BUFFER_CREATE_DEVICE_ADDRESS_CAPTURE_REPLAY_BIT : 0);
    VkMemoryRequirements needs;
    vkGetBufferMemoryRequirements(device, b.it, &needs);
    VkMemoryAllocateFlagsInfo flags = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT |
        (is_replayable ? VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_CAPTURE_REPLAY_BIT : 0)};
    VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &flags, needs.size, memory_type(needs.memoryTypeBits, kind)};
    VK(vkAllocateMemory(device, &info, NULL, &b.memory));
    VK(vkBindBufferMemory(device, b.it, b.memory, 0));
    b.addr = vkGetBufferDeviceAddress(device, &(VkBufferDeviceAddressInfo){VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = b.it});
    if (kind & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) VK(vkMapMemory(device, b.memory, 0, VK_WHOLE_SIZE, 0, (void **)&b.map));
    return b;
}
static void begin(void) {
    VK(vkBeginCommandBuffer(commands, &(VkCommandBufferBeginInfo){VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}));
}
static void run(void) {
    VkMemoryBarrier all = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(commands, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &all, 0, NULL, 0, NULL);
    VK(vkEndCommandBuffer(commands));
    VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &commands}, VK_NULL_HANDLE));
    VK(vkQueueWaitIdle(queue));
}
/* Block `block` of a sparse resource has memory at every eighth place, from its start and to its end. */
static uint64_t place(int block) { return (block % 2 ? SPARSE_SIZE / BLOCK - 1 - block * 8 : (uint64_t)block * 8) * (uint64_t)BLOCK; }
/* Which block of the pool that is. Two resources have the same ones. */
static uint32_t of_pool(int which, int block) { return which / 2 * BOUND + block; }

static void bind_sparse(void) {
    VkMemoryRequirements needs;
    for (int i = 0; i < SPARSE; i++) {
        sparse[i].size = SPARSE_SIZE;
        sparse[i].it = new_buffer(SPARSE_SIZE, VK_BUFFER_CREATE_SPARSE_BINDING_BIT | VK_BUFFER_CREATE_SPARSE_RESIDENCY_BIT | VK_BUFFER_CREATE_SPARSE_ALIASED_BIT);
        vkGetBufferMemoryRequirements(device, sparse[i].it, &needs);
        if (BLOCK % needs.alignment) BAD("blocks of %lu", (unsigned long)needs.alignment);
    }
    VkMemoryAllocateFlagsInfo flags = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryAllocateInfo info = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, &flags, SPARSE / 2 * BOUND * (uint64_t)BLOCK,
                                 memory_type(needs.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
    VK(vkAllocateMemory(device, &info, NULL, &pool));
    for (int i = 0; i < SPARSE; i++) {
        VkSparseMemoryBind all[BOUND];
        for (int j = 0; j < BOUND; j++) all[j] = (VkSparseMemoryBind){place(j), BLOCK, pool, of_pool(i, j) * (uint64_t)BLOCK, 0};
        VkSparseBufferMemoryBindInfo of = {sparse[i].it, BOUND, all};
        VK(vkQueueBindSparse(queue, 1, &(VkBindSparseInfo){VK_STRUCTURE_TYPE_BIND_SPARSE_INFO, .bufferBindCount = 1, .pBufferBinds = &of}, VK_NULL_HANDLE));
    }
    VK(vkQueueWaitIdle(queue));
}
static uint32_t content(uint32_t buffer, uint64_t at) { return mix(buffer * 65537 + (uint32_t)(at / BLOCK)); }

static uint64_t check(uint64_t sum) {
    /* As many buffers at once as there is room for. */
    for (uint32_t first = 0, next; first < count; first = next) {
        uint64_t used = 0;
        begin();
        for (next = first; next < count && used + buffers[next].size <= STAGE; used += buffers[next++].size)
            vkCmdCopyBuffer(commands, buffers[next].it, stage.it, 1, &(VkBufferCopy){0, used, buffers[next].size});
        run();
        used = 0;
        for (uint32_t i = first; i < next; i++) {
            for (uint64_t at = 0; at < buffers[i].size; at += 4) {
                uint32_t is = stage.map[(used + at) / 4];
                if (is != content(i, at)) BAD("buffer %u of %lu KB at %lu", i, (unsigned long)buffers[i].size >> 10, (unsigned long)at);
                sum = sum * 31 + is;
            }
            used += buffers[i].size;
        }
    }
    for (int i = 0; i < SPARSE; i++) {
        begin();
        /* Each block, and the one after it, which has no memory. */
        for (int j = 0; j < BOUND; j++) {
            uint64_t without = place(j) + (j % 2 ? -(uint64_t)BLOCK : BLOCK);
            VkBufferCopy both[] = {{place(j), 2ull * j * BLOCK, BLOCK}, {without, (2ull * j + 1) * BLOCK, BLOCK}};
            vkCmdCopyBuffer(commands, sparse[i].it, stage.it, 2, both);
        }
        run();
        for (int j = 0; j < 2 * BOUND; j++) for (uint32_t k = 0; k < BLOCK / 4; k++) {
            uint32_t is = stage.map[j * (BLOCK / 4) + k], was = j % 2 ? 0 : content(1u << 20, of_pool(i, j / 2) * (uint64_t)BLOCK);
            if (is != was && (j % 2 == 0 || is_strict)) BAD("sparse resource %d, block %d", i, j);
            sum = sum * 31 + was;
        }
    }
    return sum;
}

static void was_asked(int signal) { (void)signal; asked = 1; }

int main(int args, char **arg) {
    if (args < 4) return 2;
    says = open(arg[1], O_WRONLY | O_APPEND);
    if (says < 0) return 2;
    signal(SIGUSR1, was_asked);
    size_t size = strtoul(arg[2], NULL, 0) << 20;
    count = atoi(arg[3]);

    VkApplicationInfo about = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3};
    VkInstance instance;
    VK(vkCreateInstance(&(VkInstanceCreateInfo){VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &about}, NULL, &instance));
    VkPhysicalDevice all[8];
    uint32_t cards = 8;
    vkEnumeratePhysicalDevices(instance, &cards, all);
    /* The AMD card if there is one. $ANY takes another, to try this program. */
    VkPhysicalDeviceProperties is;
    for (uint32_t i = 0; i < cards && !physical; i++) {
        vkGetPhysicalDeviceProperties(all[i], &is);
        if (is.vendorID == 0x1002 || getenv("ANY")) physical = all[i];
    }
    if (!physical) BAD("no AMD card");
    VkPhysicalDeviceVulkan12Features has12 = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceFeatures2 has = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &has12};
    vkGetPhysicalDeviceFeatures2(physical, &has);
    if (!has.features.sparseBinding || !has.features.sparseResidencyBuffer || !has.features.sparseResidencyAliased)
        BAD("no sparse resources");
    is_strict = is.sparseProperties.residencyNonResidentStrict;
    int may_replay = has12.bufferDeviceAddressCaptureReplay;
    if (count + 8 > is.limits.maxMemoryAllocationCount) BAD("only %u buffers", is.limits.maxMemoryAllocationCount);
    VkQueueFamilyProperties families[16];
    uint32_t some = 16, family = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &some, families);
    VkQueueFlags wanted = VK_QUEUE_SPARSE_BINDING_BIT | VK_QUEUE_COMPUTE_BIT;
    while (family < some && (families[family].queueFlags & wanted) != wanted) family++;
    if (family == some) BAD("no queue for it");
    float priority = 1;
    VkDeviceQueueCreateInfo queues = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority};
    VkPhysicalDeviceVulkan12Features use12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .bufferDeviceAddress = 1,
                                              .bufferDeviceAddressCaptureReplay = may_replay};
    VkPhysicalDeviceFeatures use = {.sparseBinding = 1, .sparseResidencyBuffer = 1, .sparseResidencyAliased = 1};
    VK(vkCreateDevice(physical, &(VkDeviceCreateInfo){VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &use12, .queueCreateInfoCount = 1,
                      .pQueueCreateInfos = &queues, .pEnabledFeatures = &use}, NULL, &device));
    vkGetDeviceQueue(device, family, 0, &queue);
    VkCommandPool commands_of;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                           .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = family}, NULL, &commands_of));
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                                .commandPool = commands_of, .commandBufferCount = 1}, &commands));

    stage = make(STAGE, 0, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT);
    buffers = calloc(count, sizeof *buffers);
    uint64_t lowest = ~0ull, highest = 0;
    for (uint32_t i = 0; i < count; i++) {
        buffers[i] = make((uint64_t)BLOCK << i % 5, may_replay && i % 7 == 0, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
        if (buffers[i].addr < lowest) lowest = buffers[i].addr;
        if (buffers[i].addr > highest) highest = buffers[i].addr;
    }
    bind_sparse();
    for (uint32_t i = 0; i < count;) {
        begin();
        for (uint32_t end = i + 500; i < end && i < count; i++)
            for (uint64_t at = 0; at < buffers[i].size; at += BLOCK) vkCmdFillBuffer(commands, buffers[i].it, at, BLOCK, content(i, at));
        run();
    }
    /* Through one of the two that have the same memory. */
    begin();
    for (int i = 0; i < SPARSE; i += 2) for (int j = 0; j < BOUND; j++)
        vkCmdFillBuffer(commands, sparse[i].it, place(j), BLOCK, content(1u << 20, of_pool(i, j) * (uint64_t)BLOCK));
    run();
    uint32_t *plain = malloc(size);
    for (size_t i = 0; i < size / 4; i++) plain[i] = mix(i);
    say("%s: %u buffers from %#lx to %#lx, sparse ones at %#lx", is.deviceName, count, (unsigned long)lowest, (unsigned long)highest,
        (unsigned long)vkGetBufferDeviceAddress(device, &(VkBufferDeviceAddressInfo){VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = sparse[0].it}));
    say("ready");
    for (int checks = 1;; checks++) {
        while (!asked) usleep(1000);
        asked = 0;
        uint64_t normal = 0;
        for (size_t i = 0; i < size / 4; i++) {
            if (plain[i] != mix(i)) BAD("normal memory at %zu", i * 4);
            normal = normal * 31 + plain[i];
        }
        say("ok %d %016lx %016lx", checks, (unsigned long)normal, (unsigned long)check(0));
    }
}
