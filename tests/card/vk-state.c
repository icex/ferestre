// A Vulkan program without a window that goes on with what is on the card, round
// after round. Its compute part does what card-state.c does, on two queues, with a
// sparse buffer that has memory in one part and one that has none: `card-state --cpu`
// gives the same hashes. With --draw it also draws: a picture with 4 samples and depth out of
// the smaller copies (mipmaps) of the one before, through commands that were written
// once at the start. From time to time it makes a new pipeline, buffer and
// semaphore. What it draws is compared with a run that nothing interrupts.
#include <getopt.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <vulkan/vulkan.h>
#include "mix.h"
#include "vk-shaders.h"
#define STRIPE (1u << 20)
#define SIZE 1024u
#define MIPS 11
#define TRIANGLES 600
#define OK(x) do { VkResult r_ = (x); if (r_) { printf("FAILED: %s: %d\n", #x, r_); fflush(stdout); exit(1); } } while (0)
static uint32_t seed = 1, rounds = 100, every = 10, loops = 64, words = 16u << 18;
static int draws, any, pause_ms, hashes = 1;
static VkDevice d;
static VkPhysicalDevice gpu;
static VkPhysicalDeviceMemoryProperties memory;
static uint32_t family[3], families; // compute, copy, draw
static VkQueue queue[3];
static VkSemaphore timeline;
static uint64_t point = 0x123456789ull;
static VkCommandPool pool[3];

static uint32_t type(uint32_t bits, VkMemoryPropertyFlags want)
{
    for (uint32_t i = 0; i < memory.memoryTypeCount; i++)
        if (bits >> i & 1 && (memory.memoryTypes[i].propertyFlags & want) == want) return i;
    return want ? type(bits, 0) : 0;
}
static VkDeviceMemory take(VkMemoryRequirements need, VkMemoryPropertyFlags want)
{
    VkMemoryAllocateInfo info = { VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, 0, need.size, type(need.memoryTypeBits, want) };
    VkDeviceMemory it;
    OK(vkAllocateMemory(d, &info, 0, &it));
    return it;
}
static const VkMemoryPropertyFlags HERE = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, SEEN = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
static VkBuffer buffer(uint64_t size, VkMemoryPropertyFlags want, VkDeviceMemory *memory, void **cpu)
{
    uint32_t all[3] = { family[0], family[1], family[2] };
    VkBufferCreateInfo info = { VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .queueFamilyIndexCount = families, .pQueueFamilyIndices = all,
        .flags = memory ? 0 : VK_BUFFER_CREATE_SPARSE_BINDING_BIT | VK_BUFFER_CREATE_SPARSE_RESIDENCY_BIT,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
        .sharingMode = families > 1 ? VK_SHARING_MODE_CONCURRENT : VK_SHARING_MODE_EXCLUSIVE };
    VkBuffer it;
    OK(vkCreateBuffer(d, &info, 0, &it));
    if (!memory) return it;
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(d, it, &need);
    *memory = take(need, want);
    OK(vkBindBufferMemory(d, it, *memory, 0));
    if (cpu) OK(vkMapMemory(d, *memory, 0, VK_WHOLE_SIZE, 0, cpu));
    return it;
}
static VkCommandBuffer record(int which)
{
    VkCommandBufferAllocateInfo info = { VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, pool[which], VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1 };
    VkCommandBuffer it;
    OK(vkAllocateCommandBuffers(d, &info, &it));
    OK(vkBeginCommandBuffer(it, &(VkCommandBufferBeginInfo){ VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO }));
    return it;
}
static void barrier(VkCommandBuffer to)
{
    VkMemoryBarrier all = { VK_STRUCTURE_TYPE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT };
    vkCmdPipelineBarrier(to, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 1, &all, 0, 0, 0, 0);
}
static void submit(int which, VkCommandBuffer work)
{
    uint64_t next = point + 1;
    VkTimelineSemaphoreSubmitInfo time = { VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, 0, 1, &point, 1, &next };
    VkPipelineStageFlags stage = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkSubmitInfo info = { VK_STRUCTURE_TYPE_SUBMIT_INFO, &time, 1, &timeline, &stage, 1, &work, 1, &timeline };
    OK(vkQueueSubmit(queue[which], 1, &info, 0));
    point = next;
}
static void wait(void)
{
    VkSemaphoreWaitInfo info = { VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, 0, 0, 1, &timeline, &point };
    OK(vkWaitSemaphores(d, &info, 10000000000ull));
}
static void copy(VkBuffer from, uint64_t at, VkBuffer to, uint64_t where, uint64_t size)
{
    VkCommandBuffer it = record(1);
    vkCmdCopyBuffer(it, from, to, 1, &(VkBufferCopy){ at, where, size });
    barrier(it);
    OK(vkEndCommandBuffer(it));
    submit(1, it);
    wait();
    vkFreeCommandBuffers(d, pool[1], 1, &it);
}
static VkShaderModule module(const uint32_t *code, size_t size)
{
    VkShaderModule it;
    OK(vkCreateShaderModule(d, &(VkShaderModuleCreateInfo){ VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, 0, 0, size, code }, 0, &it));
    return it;
}

struct picture { VkImage image; VkImageView one, all; };
static struct picture picture(VkFormat format, uint32_t samples, uint32_t mips, VkImageUsageFlags usage, VkImageAspectFlags aspect)
{
    VkImageCreateInfo info = { VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = format, .extent = { SIZE, SIZE, 1 },
        .mipLevels = mips, .arrayLayers = 1, .samples = samples, .usage = usage };
    struct picture it;
    OK(vkCreateImage(d, &info, 0, &it.image));
    VkMemoryRequirements need;
    vkGetImageMemoryRequirements(d, it.image, &need);
    OK(vkBindImageMemory(d, it.image, take(need, HERE), 0));
    VkImageViewCreateInfo view = { VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = it.image, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format, .subresourceRange = { aspect, 0, 1, 0, 1 } };
    OK(vkCreateImageView(d, &view, 0, &it.one));
    view.subresourceRange.levelCount = mips;
    OK(vkCreateImageView(d, &view, 0, &it.all));
    return it;
}
static void turn(VkCommandBuffer to, VkImage image, VkImageAspectFlags aspect, uint32_t mip, uint32_t mips, VkImageLayout from, VkImageLayout into)
{
    VkImageMemoryBarrier it = { VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, VK_ACCESS_MEMORY_WRITE_BIT, VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
        from, into, VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_FAMILY_IGNORED, image, { aspect, mip, mips, 0, 1 } };
    vkCmdPipelineBarrier(to, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, 0, 0, 0, 0, 1, &it);
}

static struct picture color[2], many, depth;
static VkPipelineLayout draw_layout;
static VkDescriptorSet draw_set[2];
static VkBuffer vertices, seen, indirect;
static void *seen_cpu;
static VkQueryPool queries;

static VkPipeline draw_pipeline(uint32_t late)
{
    VkSpecializationMapEntry entry = { 0, 0, 4 };
    VkSpecializationInfo special = { 1, &entry, 4, &late };
    VkPipelineShaderStageCreateInfo stages[2] = {
        { VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_VERTEX_BIT, module(vk_draw_vert, sizeof vk_draw_vert), "main", 0 },
        { VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_FRAGMENT_BIT, module(vk_draw_frag, sizeof vk_draw_frag), "main", &special } };
    VkVertexInputBindingDescription binding = { 0, 16, VK_VERTEX_INPUT_RATE_VERTEX };
    VkVertexInputAttributeDescription attribute = { 0, 0, VK_FORMAT_R32G32B32A32_SFLOAT, 0 };
    VkPipelineVertexInputStateCreateInfo input = { VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO, 0, 0, 1, &binding, 1, &attribute };
    VkPipelineInputAssemblyStateCreateInfo assembly = { VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, 0, 0, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, 0 };
    VkViewport view = { 0, 0, SIZE, SIZE, 0, 1 };
    VkRect2D cut = { { 0, 0 }, { SIZE, SIZE } };
    VkPipelineViewportStateCreateInfo viewport = { VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, 0, 0, 1, &view, 1, &cut };
    VkPipelineRasterizationStateCreateInfo raster = { VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .lineWidth = 1 };
    VkPipelineMultisampleStateCreateInfo sample = { VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, .rasterizationSamples = 4 };
    VkPipelineDepthStencilStateCreateInfo stencil = { VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, .depthTestEnable = 1, .depthWriteEnable = 1, .depthCompareOp = VK_COMPARE_OP_LESS_OR_EQUAL };
    VkPipelineColorBlendAttachmentState one = { 1, VK_BLEND_FACTOR_SRC_ALPHA, VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA, VK_BLEND_OP_ADD, VK_BLEND_FACTOR_ONE, VK_BLEND_FACTOR_ZERO, VK_BLEND_OP_ADD, 15 };
    VkPipelineColorBlendStateCreateInfo blend = { VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1, .pAttachments = &one };
    VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    VkPipelineRenderingCreateInfo rendering = { VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO, 0, 0, 1, &format, VK_FORMAT_D32_SFLOAT, 0 };
    VkGraphicsPipelineCreateInfo info = { VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, &rendering, 0, 2, stages, &input, &assembly, 0, &viewport, &raster, &sample, &stencil, &blend, 0, draw_layout, 0, 0, 0, 0 };
    VkPipeline it;
    OK(vkCreateGraphicsPipelines(d, 0, 1, &info, 0, &it));
    vkDestroyShaderModule(d, stages[0].module, 0);
    vkDestroyShaderModule(d, stages[1].module, 0);
    return it;
}
#define COLOR VK_IMAGE_ASPECT_COLOR_BIT
static VkCommandBuffer draw_commands(uint32_t to, VkPipeline pipeline, uint32_t round)
{
    VkCommandBuffer it = record(2);
    struct picture *out = &color[to];
    const VkImageLayout GENERAL = VK_IMAGE_LAYOUT_GENERAL, SAMPLED = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, OUT = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    const VkImageLayout FROM = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, INTO = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    vkCmdResetQueryPool(it, queries, 0, 1);
    turn(it, out->image, COLOR, 0, MIPS, 0, OUT);
    turn(it, many.image, COLOR, 0, 1, 0, OUT);
    turn(it, depth.image, VK_IMAGE_ASPECT_DEPTH_BIT, 0, 1, 0, GENERAL);
    VkRenderingAttachmentInfo target = { VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, 0, many.one, OUT, VK_RESOLVE_MODE_AVERAGE_BIT, out->one, OUT, VK_ATTACHMENT_LOAD_OP_CLEAR, VK_ATTACHMENT_STORE_OP_STORE, { { { 0.2f, 0.3f, 0.4f, 1 } } } };
    VkRenderingAttachmentInfo deep = { VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = depth.one, .imageLayout = GENERAL, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE, .clearValue = { .depthStencil = { 1, 0 } } };
    VkRenderingInfo info = { VK_STRUCTURE_TYPE_RENDERING_INFO, .renderArea = { { 0, 0 }, { SIZE, SIZE } }, .layerCount = 1, .colorAttachmentCount = 1, .pColorAttachments = &target, .pDepthAttachment = &deep };
    vkCmdBeginRendering(it, &info);
    vkCmdBindPipeline(it, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
    vkCmdBindDescriptorSets(it, VK_PIPELINE_BIND_POINT_GRAPHICS, draw_layout, 0, 1, &draw_set[!to], 0, 0);
    vkCmdPushConstants(it, draw_layout, VK_SHADER_STAGE_VERTEX_BIT, 0, 8, (uint32_t[]){ round, seed });
    vkCmdBindVertexBuffers(it, 0, 1, &vertices, &(VkDeviceSize){ 0 });
    vkCmdBeginQuery(it, queries, 0, VK_QUERY_CONTROL_PRECISE_BIT);
    vkCmdDrawIndirect(it, indirect, 0, 1, 16);
    vkCmdEndQuery(it, queries, 0);
    vkCmdEndRendering(it);
    turn(it, out->image, COLOR, 0, 1, OUT, FROM);
    vkCmdCopyImageToBuffer(it, out->image, FROM, seen, 1, &(VkBufferImageCopy){ .imageSubresource = { COLOR, 0, 0, 1 }, .imageExtent = { SIZE, SIZE, 1 } });
    for (uint32_t mip = 1; mip < MIPS; mip++) {
        int was = SIZE >> (mip - 1), now = SIZE >> mip;
        turn(it, out->image, COLOR, mip, 1, 0, INTO);
        VkImageBlit blit = { { COLOR, mip - 1, 0, 1 }, { { 0 }, { was, was, 1 } }, { COLOR, mip, 0, 1 }, { { 0 }, { now, now, 1 } } };
        vkCmdBlitImage(it, out->image, FROM, out->image, INTO, 1, &blit, VK_FILTER_LINEAR);
        turn(it, out->image, COLOR, mip, 1, INTO, FROM);
    }
    turn(it, out->image, COLOR, 0, MIPS, FROM, SAMPLED);
    if (hashes) vkCmdCopyQueryPoolResults(it, queries, 0, 1, seen, SIZE * SIZE * 4, 8, VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WAIT_BIT);
    barrier(it);
    OK(vkEndCommandBuffer(it));
    return it;
}
static VkDescriptorSetLayout set_layout(uint32_t count, VkDescriptorType type, VkShaderStageFlags stage)
{
    VkDescriptorSetLayoutBinding all[4];
    for (uint32_t i = 0; i < count; i++) all[i] = (VkDescriptorSetLayoutBinding){ i, type, 1, stage, 0 };
    VkDescriptorSetLayout it;
    OK(vkCreateDescriptorSetLayout(d, &(VkDescriptorSetLayoutCreateInfo){ VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, 0, 0, count, all }, 0, &it));
    return it;
}
static VkPipelineLayout layout(VkDescriptorSetLayout set, VkShaderStageFlags stage)
{
    VkPushConstantRange range = { stage, 0, 8 };
    VkPipelineLayout it;
    OK(vkCreatePipelineLayout(d, &(VkPipelineLayoutCreateInfo){ VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, 0, 0, 1, &set, 1, &range }, 0, &it));
    return it;
}
static VkDescriptorPool sets;
static VkDescriptorSet set(VkDescriptorSetLayout layout)
{
    VkDescriptorSet it;
    OK(vkAllocateDescriptorSets(d, &(VkDescriptorSetAllocateInfo){ VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, 0, sets, 1, &layout }, &it));
    return it;
}

static void device(void)
{
    VkApplicationInfo app = { VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_3 };
    VkInstance instance;
    OK(vkCreateInstance(&(VkInstanceCreateInfo){ VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app }, 0, &instance));
    VkPhysicalDevice all[8];
    uint32_t count = 8;
    vkEnumeratePhysicalDevices(instance, &count, all);
    VkPhysicalDeviceProperties about;
    for (uint32_t i = 0; i < count && !gpu; i++) {
        vkGetPhysicalDeviceProperties(all[i], &about);
        if (any || (about.vendorID == 0x1002 && about.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU)) gpu = all[i];
    }
    if (!gpu) { printf("SKIPPED: no card of AMD\n"); exit(77); }
    vkGetPhysicalDeviceMemoryProperties(gpu, &memory);
    VkQueueFamilyProperties kinds[16];
    count = 16;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &count, kinds);
    uint32_t sparse = 0;
    for (uint32_t i = 0; i < count; i++) {
        VkQueueFlags can = kinds[i].queueFlags;
        if (can & VK_QUEUE_GRAPHICS_BIT) { family[2] = i; if (can & VK_QUEUE_SPARSE_BINDING_BIT) sparse = i; }
    }
    family[0] = family[1] = family[2];
    for (uint32_t i = 0; i < count; i++) {
        VkQueueFlags can = kinds[i].queueFlags;
        if (can & VK_QUEUE_COMPUTE_BIT && !(can & VK_QUEUE_GRAPHICS_BIT)) family[0] = i;
        if (can & VK_QUEUE_TRANSFER_BIT && !(can & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT | VK_QUEUE_VIDEO_DECODE_BIT_KHR | VK_QUEUE_VIDEO_ENCODE_BIT_KHR))) family[1] = i;
        if (!(kinds[sparse].queueFlags & VK_QUEUE_SPARSE_BINDING_BIT) && can & VK_QUEUE_SPARSE_BINDING_BIT) sparse = i;
    }
    float one = 1;
    VkDeviceQueueCreateInfo queues[4];
    uint32_t want[4] = { family[0], family[1], family[2], sparse }, different[4];
    families = 0;
    for (int i = 0; i < 4; i++) {
        uint32_t k = 0;
        while (k < families && different[k] != want[i]) k++;
        if (k < families) continue;
        different[families] = want[i];
        queues[families++] = (VkDeviceQueueCreateInfo){ VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, want[i], 1, &one };
    }
    VkPhysicalDeviceVulkan13Features three = { VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES, .dynamicRendering = 1, .synchronization2 = 1 };
    VkPhysicalDeviceVulkan12Features two = { VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, &three, .timelineSemaphore = 1 };
    VkPhysicalDeviceFeatures features = { .sparseBinding = 1, .sparseResidencyBuffer = 1, .occlusionQueryPrecise = 1 };
    VkDeviceCreateInfo info = { VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, &two, 0, families, queues, .pEnabledFeatures = &features };
    OK(vkCreateDevice(gpu, &info, 0, &d));
    for (int i = 0; i < 3; i++) {
        vkGetDeviceQueue(d, family[i], 0, &queue[i]);
        OK(vkCreateCommandPool(d, &(VkCommandPoolCreateInfo){ VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, family[i] }, 0, &pool[i]));
    }
    printf("%s, compute %u, copy %u, draw %u, sparse %u\n", about.deviceName, family[0], family[1], family[2], sparse);
    // The families that buffers are shared by.
    families = 0;
    uint32_t used[3];
    for (int i = 0; i < 3; i++) { uint32_t k = 0; while (k < families && used[k] != family[i]) k++; if (k == families) used[families++] = family[i]; }
    VkSemaphoreTypeCreateInfo kind = { VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO, 0, VK_SEMAPHORE_TYPE_TIMELINE, point };
    OK(vkCreateSemaphore(d, &(VkSemaphoreCreateInfo){ VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, &kind, 0 }, 0, &timeline));
    vkGetDeviceQueue(d, sparse, 0, &queue[2]);
}

int main(int count, char **args)
{
    int it;
    static const struct option options[] = { { "draw", 0, 0, 'd' }, { "any", 0, 0, 'a' }, { "no-hash", 0, 0, 'n' }, { "rounds", 1, 0, 'r' }, { "seed", 1, 0, 's' },
        { "mb", 1, 0, 'm' }, { "loops", 1, 0, 'l' }, { "every", 1, 0, 'e' }, { "pause", 1, 0, 'p' }, { 0 } };
    while ((it = getopt_long(count, args, "", options, 0)) != -1) switch (it) {
        case 'd': draws = 1; break;
        case 'a': any = 1; break;
        case 'n': hashes = 0; break;
        case 'r': rounds = atoi(optarg); break;
        case 's': seed = atoi(optarg); break;
        case 'm': words = (uint32_t)atoi(optarg) << 18; break;
        case 'l': loops = atoi(optarg); break;
        case 'e': every = atoi(optarg); break;
        case 'p': pause_ms = atoi(optarg); break;
        default: return 2;
    }
    if (words < 1 << 18 || !loops || !every) return 2;
    device();
    VkDeviceMemory unused, part;
    void *staging_cpu;
    VkBuffer a[2] = { buffer(words * 4ull, HERE, &unused, 0), buffer(words * 4ull, HERE, &unused, 0) };
    VkBuffer sparse[2] = { buffer(64u << 20, 0, 0, 0), buffer(256u << 20, 0, 0, 0) };
    VkBuffer staging = buffer(STRIPE, SEEN | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, &unused, &staging_cpu);
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(d, sparse[0], &need);
    need.size = BOUND;
    part = take(need, HERE);
    VkSparseMemoryBind piece = { BOUND_AT, BOUND, part, 0, 0 };
    VkSparseBufferMemoryBindInfo pieces = { sparse[0], 1, &piece };
    // queue[2] is the one for sparse memory until here.
    OK(vkQueueBindSparse(queue[2], 1, &(VkBindSparseInfo){ VK_STRUCTURE_TYPE_BIND_SPARSE_INFO, .bufferBindCount = 1, .pBufferBinds = &pieces }, 0));
    OK(vkQueueWaitIdle(queue[2]));
    vkGetDeviceQueue(d, family[2], 0, &queue[2]);
    uint32_t *to = staging_cpu;
    for (uint32_t at = 0; at < words; at += STRIPE / 4) {
        for (uint32_t i = 0; i < STRIPE / 4; i++) to[i] = first_word(at + i, seed);
        copy(staging, 0, a[0], at * 4ull, STRIPE);
    }
    for (uint32_t at = 0; at < BOUND / 4; at += STRIPE / 4) {
        for (uint32_t i = 0; i < STRIPE / 4; i++) to[i] = bound_word(at + i, seed);
        copy(staging, 0, sparse[0], BOUND_AT + at * 4ull, STRIPE);
    }
    VkDescriptorPoolSize sizes[2] = { { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 8 }, { VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 2 } };
    OK(vkCreateDescriptorPool(d, &(VkDescriptorPoolCreateInfo){ VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, 0, 0, 4, 2, sizes }, 0, &sets));
    VkDescriptorSetLayout mix_sets = set_layout(4, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_SHADER_STAGE_COMPUTE_BIT);
    VkPipelineLayout mix_layout = layout(mix_sets, VK_SHADER_STAGE_COMPUTE_BIT);
    VkDescriptorSet mix_set[2];
    for (int i = 0; i < 2; i++) {
        mix_set[i] = set(mix_sets);
        VkDescriptorBufferInfo all[4] = { { a[i], 0, VK_WHOLE_SIZE }, { a[!i], 0, VK_WHOLE_SIZE }, { sparse[0], 0, WINDOW }, { sparse[1], 0, WINDOW } };
        vkUpdateDescriptorSets(d, 1, &(VkWriteDescriptorSet){ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, mix_set[i], 0, 0, 4, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 0, all, 0 }, 0, 0);
    }
    VkComputePipelineCreateInfo compute = { VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = mix_layout,
        .stage = { VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, 0, 0, VK_SHADER_STAGE_COMPUTE_BIT, module(vk_mix_comp, sizeof vk_mix_comp), "main", 0 } };
    VkPipeline mix;
    OK(vkCreateComputePipelines(d, 0, 1, &compute, 0, &mix));

    VkCommandBuffer once[2];
    VkPipeline pipeline = 0;
    if (draws) {
        color[0] = picture(VK_FORMAT_R8G8B8A8_UNORM, 1, MIPS, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT, COLOR);
        color[1] = picture(VK_FORMAT_R8G8B8A8_UNORM, 1, MIPS, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT, COLOR);
        many = picture(VK_FORMAT_R8G8B8A8_UNORM, 4, 1, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, COLOR);
        depth = picture(VK_FORMAT_D32_SFLOAT, 4, 1, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_IMAGE_ASPECT_DEPTH_BIT);
        void *cpu;
        seen = buffer(SIZE * SIZE * 4 + 8, SEEN | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, &unused, &seen_cpu);
        indirect = buffer(16, SEEN, &unused, &cpu);
        memcpy(cpu, (uint32_t[]){ TRIANGLES * 3, 3, 0, 0 }, 16);
        vertices = buffer(TRIANGLES * 48, HERE, &unused, 0);
        float *corner = staging_cpu;
        for (int i = 0; i < TRIANGLES * 3; i++) {
            *corner++ = i % 3 == 1 ? 0.5f : -0.5f;
            *corner++ = i % 3 == 2 ? 0.5f : -0.5f;
            *corner++ = (i / 3 * 59 % TRIANGLES) / (float)TRIANGLES;
            *corner++ = i / 3;
        }
        copy(staging, 0, vertices, 0, TRIANGLES * 48);
        VkSampler sampler;
        OK(vkCreateSampler(d, &(VkSamplerCreateInfo){ VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, .magFilter = VK_FILTER_LINEAR, .minFilter = VK_FILTER_LINEAR, .mipmapMode = VK_SAMPLER_MIPMAP_MODE_LINEAR, .maxLod = 100 }, 0, &sampler));
        VkDescriptorSetLayout draw_sets = set_layout(1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, VK_SHADER_STAGE_FRAGMENT_BIT);
        draw_layout = layout(draw_sets, VK_SHADER_STAGE_VERTEX_BIT);
        OK(vkCreateQueryPool(d, &(VkQueryPoolCreateInfo){ VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, 0, 0, VK_QUERY_TYPE_OCCLUSION, 1, 0 }, 0, &queries));
        VkCommandBuffer first = record(2);
        for (int i = 0; i < 2; i++) {
            draw_set[i] = set(draw_sets);
            VkDescriptorImageInfo image = { sampler, color[i].all, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
            vkUpdateDescriptorSets(d, 1, &(VkWriteDescriptorSet){ VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, 0, draw_set[i], 0, 0, 1, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, &image, 0, 0 }, 0, 0);
            VkClearColorValue gray = { { 0.5f, 0.25f, 0.75f, 1 } };
            VkImageSubresourceRange all = { COLOR, 0, MIPS, 0, 1 };
            turn(first, color[i].image, COLOR, 0, MIPS, 0, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
            vkCmdClearColorImage(first, color[i].image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &gray, 1, &all);
            turn(first, color[i].image, COLOR, 0, MIPS, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
        }
        OK(vkEndCommandBuffer(first));
        submit(2, first);
        wait();
        pipeline = draw_pipeline(0);
        for (int i = 0; i < 2; i++) once[i] = draw_commands(i, pipeline, 0);
    }

    uint64_t hash = 0xcbf29ce484222325ull, drawn = hash;
    for (uint32_t round = 0; round < rounds; round++) {
        VkCommandBuffer work = record(0);
        vkCmdBindPipeline(work, VK_PIPELINE_BIND_POINT_COMPUTE, mix);
        vkCmdBindDescriptorSets(work, VK_PIPELINE_BIND_POINT_COMPUTE, mix_layout, 0, 1, &mix_set[round % 2], 0, 0);
        vkCmdPushConstants(work, mix_layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, 8, (uint32_t[]){ key_of(seed, round), loops });
        vkCmdDispatch(work, words / 64, 1, 1);
        barrier(work);
        OK(vkEndCommandBuffer(work));
        submit(0, work);
        copy(a[!(round % 2)], round * STRIPE % (words * 4), staging, 0, STRIPE);
        vkFreeCommandBuffers(d, pool[0], 1, &work);
        hash = fnv(hash, staging_cpu, STRIPE);
        if (draws) {
            VkPipeline late = 0;
            VkCommandBuffer mine = once[round % 2];
            // Now and then with new things, that the program has not made before.
            if (round % 16 >= 14) mine = draw_commands(round % 2, late = draw_pipeline(round), round);
            submit(2, mine);
            wait();
            drawn = fnv(drawn, seen_cpu, SIZE * SIZE * 4 + 8);
            if (late) {
                vkFreeCommandBuffers(d, pool[2], 1, &mine);
                vkDestroyPipeline(d, late, 0);
                VkDeviceMemory memory;
                VkBuffer more = buffer(3u << 20, HERE, &memory, 0);
                copy(staging, 0, more, 1u << 20, STRIPE);
                copy(more, 1u << 20, staging, 0, STRIPE);
                drawn = fnv(drawn, staging_cpu, STRIPE);
                vkDestroyBuffer(d, more, 0);
                vkFreeMemory(d, memory, 0);
            }
        }
        if ((round + 1) % every == 0) { printf("round %u %016llx %016llx\n", round + 1, (unsigned long long)hash, (unsigned long long)drawn); fflush(stdout); }
        if (pause_ms) usleep(pause_ms * 1000);
    }
    for (uint32_t at = 0; at < words; at += STRIPE / 4) {
        copy(a[rounds % 2], at * 4ull, staging, 0, STRIPE);
        hash = fnv(hash, staging_cpu, STRIPE);
    }
    copy(sparse[0], BOUND_AT + STRIPE, staging, 0, STRIPE);
    hash = fnv(hash, staging_cpu, STRIPE);
    if (draws) printf("drawn %016llx\n", (unsigned long long)drawn);
    printf("final %016llx\n", (unsigned long long)hash);
    return 0;
}
