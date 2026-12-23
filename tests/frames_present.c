/*
 * Present a known number of frames at a known rate through the real Vulkan
 * loader and driver, to check the frame counter layer against.
 *
 *   frames_present [--surface headless|xcb] [--frames N] [--rate HZ]
 *                  [--size WxH] [--windows N] [--device NAME] [--validate]
 *
 * --rate 0 presents as fast as the driver takes frames. Each of the windows
 * has its own thread and device. The first one is the largest, and the others
 * present only while it does, so it alone should be counted. Each frame clears
 * the image. Prints one JSON object: the successful presents of the
 * first window, the rate of its last 256 by its own clock, the median
 * time a vkQueuePresentKHR took, the number of validation messages, and whether the
 * Khronos validation layer was loaded.
 *
 * xcb needs a private X server, such as Xvfb: never run it
 * on the desktop. Built and run by tests/run-frames-layer-tests.py.
 */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <xcb/xcb.h>

#define VK_USE_PLATFORM_XCB_KHR
#include <vulkan/vulkan.h>

#define MUST(call)                                                             \
    do {                                                                       \
        VkResult r_ = (call);                                                  \
        if (r_ < 0) {                                                          \
            fprintf(stderr, "%s: %d\n", #call, r_);                            \
            exit(3);                                                           \
        }                                                                      \
    } while (0)

static int frames = 600, windows = 1, validate, use_xcb;
static double rate = 60;
static uint32_t width = 1280, height = 720;
static const char *want_device = "";
static VkInstance instance;
static VkPhysicalDevice physical;
static uint32_t family;
static xcb_connection_t *xcb;
static int messages;
static pthread_t threads[8];
static int first_shown, first_done;

struct result {
    uint64_t presents;
    uint32_t *inside; /* nanoseconds of each call */
    uint64_t times[256]; /* the last ones, as many as the file keeps */
};

static uint64_t now(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000000ull + t.tv_nsec;
}

static int by_size(const void *a, const void *b)
{
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

/* Whether a library is loaded, however it was asked for. */
static int mapped(const char *name)
{
    char line[4096];
    int found = 0;
    FILE *maps = fopen("/proc/self/maps", "r");

    while (maps && !found && fgets(line, sizeof(line), maps))
        found = strstr(line, name) != NULL;
    if (maps)
        fclose(maps);
    return found;
}

static VKAPI_ATTR VkBool32 VKAPI_CALL on_message(VkDebugUtilsMessageSeverityFlagBitsEXT severity,
        VkDebugUtilsMessageTypeFlagsEXT type, const VkDebugUtilsMessengerCallbackDataEXT *data,
        void *user)
{
    (void)severity, (void)type, (void)user;
    __atomic_fetch_add(&messages, 1, __ATOMIC_RELAXED);
    fprintf(stderr, "validation: %s\n", data->pMessage);
    return VK_FALSE;
}

static VkSurfaceKHR make_surface(int index)
{
    VkSurfaceKHR surface;

    if (use_xcb) {
        xcb_screen_t *screen = xcb_setup_roots_iterator(xcb_get_setup(xcb)).data;
        xcb_window_t window = xcb_generate_id(xcb);
        xcb_create_window(xcb, XCB_COPY_FROM_PARENT, window, screen->root, 0, 0, width >> index,
                          height >> index, 0, XCB_WINDOW_CLASS_INPUT_OUTPUT, screen->root_visual, 0,
                          NULL);
        xcb_map_window(xcb, window);
        xcb_flush(xcb);
        VkXcbSurfaceCreateInfoKHR info = { .sType = VK_STRUCTURE_TYPE_XCB_SURFACE_CREATE_INFO_KHR,
                                           .connection = xcb, .window = window };
        MUST(vkCreateXcbSurfaceKHR(instance, &info, NULL, &surface));
    } else {
        VkHeadlessSurfaceCreateInfoEXT info = {
            .sType = VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT };
        PFN_vkCreateHeadlessSurfaceEXT create = (PFN_vkCreateHeadlessSurfaceEXT)
            vkGetInstanceProcAddr(instance, "vkCreateHeadlessSurfaceEXT");
        MUST(create(instance, &info, NULL, &surface));
    }
    return surface;
}

static void *present_window(void *arg)
{
    static struct result results[8];
    int index = (int)(intptr_t)arg;
    struct result *out = &results[index];
    VkSurfaceKHR surface = make_surface(index);
    float priority = 1;
    const char *extension = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    VkDevice device;
    VkQueue queue;
    VkBool32 supported = VK_FALSE;

    VkDeviceQueueCreateInfo queue_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                                           .queueFamilyIndex = family, .queueCount = 1,
                                           .pQueuePriorities = &priority };
    VkDeviceCreateInfo device_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                                       .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
                                       .enabledExtensionCount = 1,
                                       .ppEnabledExtensionNames = &extension };
    MUST(vkCreateDevice(physical, &device_info, NULL, &device));
    vkGetDeviceQueue(device, family, 0, &queue);
    MUST(vkGetPhysicalDeviceSurfaceSupportKHR(physical, family, surface, &supported));
    if (!supported) {
        fprintf(stderr, "this device cannot present to this surface\n");
        exit(3);
    }

    VkSurfaceCapabilitiesKHR caps;
    MUST(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(physical, surface, &caps));
    VkSurfaceFormatKHR formats[64];
    uint32_t count = 64;
    MUST(vkGetPhysicalDeviceSurfaceFormatsKHR(physical, surface, &count, formats));
    VkPresentModeKHR modes[16], mode = VK_PRESENT_MODE_FIFO_KHR;
    uint32_t mode_count = 16;
    MUST(vkGetPhysicalDeviceSurfacePresentModesKHR(physical, surface, &mode_count, modes));
    for (uint32_t i = 0; i < mode_count; i++)
        if (modes[i] == VK_PRESENT_MODE_IMMEDIATE_KHR ||
            (modes[i] == VK_PRESENT_MODE_MAILBOX_KHR && mode != VK_PRESENT_MODE_IMMEDIATE_KHR))
            mode = modes[i];
    VkExtent2D extent = caps.currentExtent;
    if (extent.width == UINT32_MAX)
        extent = (VkExtent2D){ width >> index, height >> index };
    uint32_t want = caps.minImageCount + 1;
    if (caps.maxImageCount && want > caps.maxImageCount)
        want = caps.maxImageCount;
    VkSwapchainCreateInfoKHR info = { .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
                                      .surface = surface, .minImageCount = want,
                                      .imageFormat = formats[0].format,
                                      .imageColorSpace = formats[0].colorSpace,
                                      .imageExtent = extent, .imageArrayLayers = 1,
                                      .imageUsage = VK_IMAGE_USAGE_TRANSFER_DST_BIT,
                                      .preTransform = caps.currentTransform,
                                      .compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
                                      .presentMode = mode, .clipped = VK_TRUE };
    if (!(caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR))
        info.compositeAlpha = VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;
    VkSwapchainKHR swapchain;
    MUST(vkCreateSwapchainKHR(device, &info, NULL, &swapchain));
    VkImage images[16];
    uint32_t image_count = 16;
    MUST(vkGetSwapchainImagesKHR(device, swapchain, &image_count, images));

    VkCommandPoolCreateInfo pool_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                                          .queueFamilyIndex = family };
    VkCommandPool pool;
    MUST(vkCreateCommandPool(device, &pool_info, NULL, &pool));
    VkCommandBuffer commands[16];
    VkCommandBufferAllocateInfo alloc = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                                          .commandPool = pool,
                                          .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                                          .commandBufferCount = image_count };
    MUST(vkAllocateCommandBuffers(device, &alloc, commands));
    VkSemaphoreCreateInfo sem_info = { .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO };
    VkFenceCreateInfo fence_info = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
                                     .flags = VK_FENCE_CREATE_SIGNALED_BIT };
    /* One wait semaphore and fence per image, and a spare acquire semaphore. */
    VkSemaphore acquired[17], rendered[16];
    VkFence done[16];
    MUST(vkCreateSemaphore(device, &sem_info, NULL, &acquired[image_count]));
    for (uint32_t i = 0; i < image_count; i++) {
        MUST(vkCreateSemaphore(device, &sem_info, NULL, &acquired[i]));
        MUST(vkCreateSemaphore(device, &sem_info, NULL, &rendered[i]));
        MUST(vkCreateFence(device, &fence_info, NULL, &done[i]));
        VkCommandBufferBeginInfo begin = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
        VkImageSubresourceRange range = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 };
        VkImageMemoryBarrier barrier = { .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                                         .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
                                         .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED,
                                         .newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                                         .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                                         .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                                         .image = images[i], .subresourceRange = range };
        VkClearColorValue color = { .float32 = { 0.1f * i, 0.3f, 0.5f, 1 } };
        MUST(vkBeginCommandBuffer(commands[i], &begin));
        vkCmdPipelineBarrier(commands[i], VK_PIPELINE_STAGE_TRANSFER_BIT,
                             VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
        vkCmdClearColorImage(commands[i], images[i], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &color, 1,
                             &range);
        barrier.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier.dstAccessMask = 0;
        barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        barrier.newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
        vkCmdPipelineBarrier(commands[i], VK_PIPELINE_STAGE_TRANSFER_BIT,
                             VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
        MUST(vkEndCommandBuffer(commands[i]));
    }

    out->inside = calloc(frames, sizeof(*out->inside));
    uint64_t start = now(), step = rate > 0 ? (uint64_t)(1e9 / rate) : 0;
    for (int frame = 0; frame < frames; frame++) {
        if (index && __atomic_load_n(&first_done, __ATOMIC_ACQUIRE))
            break;
        if (step) {
            uint64_t due = start + step * frame;
            struct timespec t = { due / 1000000000ull, due % 1000000000ull };
            clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, NULL);
        }
        uint32_t image;
        VkSemaphore spare = acquired[image_count];
        MUST(vkAcquireNextImageKHR(device, swapchain, UINT64_MAX, spare, VK_NULL_HANDLE, &image));
        MUST(vkWaitForFences(device, 1, &done[image], VK_TRUE, UINT64_MAX));
        MUST(vkResetFences(device, 1, &done[image]));
        acquired[image_count] = acquired[image];
        acquired[image] = spare;
        VkPipelineStageFlags stage = VK_PIPELINE_STAGE_TRANSFER_BIT;
        VkSubmitInfo submit = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .waitSemaphoreCount = 1,
                                .pWaitSemaphores = &acquired[image], .pWaitDstStageMask = &stage,
                                .commandBufferCount = 1, .pCommandBuffers = &commands[image],
                                .signalSemaphoreCount = 1,
                                .pSignalSemaphores = &rendered[image] };
        MUST(vkQueueSubmit(queue, 1, &submit, done[image]));
        VkPresentInfoKHR present = { .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
                                     .waitSemaphoreCount = 1, .pWaitSemaphores = &rendered[image],
                                     .swapchainCount = 1, .pSwapchains = &swapchain,
                                     .pImageIndices = &image };
        uint64_t before = now();
        MUST(vkQueuePresentKHR(queue, &present));
        uint64_t after = now();
        out->inside[frame] = (uint32_t)(after - before);
        out->times[out->presents++ % 256] = after;
        if (!index)
            __atomic_store_n(&first_shown, 1, __ATOMIC_RELEASE);
    }
    if (!index) {
        __atomic_store_n(&first_done, 1, __ATOMIC_RELEASE);
        for (int i = 1; i < windows; i++)
            pthread_join(threads[i], NULL);
    }

    MUST(vkDeviceWaitIdle(device));
    vkDestroySwapchainKHR(device, swapchain, NULL);
    vkDestroySemaphore(device, acquired[image_count], NULL);
    for (uint32_t i = 0; i < image_count; i++) {
        vkDestroySemaphore(device, acquired[i], NULL);
        vkDestroySemaphore(device, rendered[i], NULL);
        vkDestroyFence(device, done[i], NULL);
    }
    vkDestroyCommandPool(device, pool, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroySurfaceKHR(instance, surface, NULL);
    return out;
}

int main(int argc, char **argv)
{
    for (int i = 1; i < argc; i++) {
        const char *value = i + 1 < argc ? argv[i + 1] : "";
        if (!strcmp(argv[i], "--validate")) {
            validate = 1;
            continue;
        }
        i++;
        if (!strcmp(argv[i - 1], "--surface"))
            use_xcb = !strcmp(value, "xcb");
        else if (!strcmp(argv[i - 1], "--frames"))
            frames = atoi(value);
        else if (!strcmp(argv[i - 1], "--rate"))
            rate = atof(value);
        else if (!strcmp(argv[i - 1], "--windows"))
            windows = atoi(value);
        else if (!strcmp(argv[i - 1], "--device"))
            want_device = value;
        else if (strcmp(argv[i - 1], "--size") || sscanf(value, "%ux%u", &width, &height) != 2) {
            fprintf(stderr, "unknown argument %s\n", argv[i - 1]);
            return 2;
        }
    }
    if (windows < 1 || windows > 8 || frames < 2)
        return 2;
    if (use_xcb && xcb_connection_has_error(xcb = xcb_connect(NULL, NULL))) {
        fprintf(stderr, "no X server\n");
        return 3;
    }

    const char *layers[] = { "VK_LAYER_KHRONOS_validation" };
    const char *extensions[3] = { VK_KHR_SURFACE_EXTENSION_NAME,
                                  use_xcb ? VK_KHR_XCB_SURFACE_EXTENSION_NAME
                                          : VK_EXT_HEADLESS_SURFACE_EXTENSION_NAME,
                                  VK_EXT_DEBUG_UTILS_EXTENSION_NAME };
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
                              .apiVersion = VK_API_VERSION_1_1 };
    VkDebugUtilsMessengerCreateInfoEXT debug = {
        .sType = VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT,
        .messageSeverity = VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT |
                           VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT,
        .messageType = VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT |
                       VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT,
        .pfnUserCallback = on_message };
    VkInstanceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
                                  .pNext = validate ? &debug : NULL, .pApplicationInfo = &app,
                                  .enabledLayerCount = validate, .ppEnabledLayerNames = layers,
                                  .enabledExtensionCount = 2 + validate,
                                  .ppEnabledExtensionNames = extensions };
    MUST(vkCreateInstance(&info, NULL, &instance));
    VkDebugUtilsMessengerEXT messenger = VK_NULL_HANDLE;
    if (validate)
        MUST(((PFN_vkCreateDebugUtilsMessengerEXT)vkGetInstanceProcAddr(
            instance, "vkCreateDebugUtilsMessengerEXT"))(instance, &debug, NULL, &messenger));

    VkPhysicalDevice found[8];
    VkPhysicalDeviceProperties props;
    uint32_t count = 8;
    MUST(vkEnumeratePhysicalDevices(instance, &count, found));
    for (uint32_t i = 0; i < count && !physical; i++) {
        vkGetPhysicalDeviceProperties(found[i], &props);
        if (strcasestr(props.deviceName, want_device))
            physical = found[i];
    }
    if (!physical) {
        fprintf(stderr, "no device named %s\n", want_device);
        return 3;
    }
    VkQueueFamilyProperties families[16];
    count = 16;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &count, families);
    while (family < count && !(families[family].queueFlags & VK_QUEUE_GRAPHICS_BIT))
        family++;

    void *value;
    pthread_create(&threads[0], NULL, present_window, NULL);
    while (windows > 1 && !__atomic_load_n(&first_shown, __ATOMIC_ACQUIRE))
        usleep(1000);
    for (int i = 1; i < windows; i++)
        pthread_create(&threads[i], NULL, present_window, (void *)(intptr_t)i);
    pthread_join(threads[0], &value);
    struct result *result = value;
    int khronos = mapped("libVkLayer_khronos_validation");
    if (validate)
        ((PFN_vkDestroyDebugUtilsMessengerEXT)vkGetInstanceProcAddr(
            instance, "vkDestroyDebugUtilsMessengerEXT"))(instance, messenger, NULL);
    vkDestroyInstance(instance, NULL);
    qsort(result->inside, result->presents, sizeof(*result->inside), by_size);
    uint64_t kept = result->presents < 256 ? result->presents : 256;
    uint64_t last = result->times[(result->presents - 1) % 256];
    uint64_t first = result->times[(result->presents - kept) % 256];
    printf("{\"device\": \"%s\", \"pid\": %d, \"presents\": %llu, \"fps\": %.3f, "
           "\"present_ns\": %u, \"messages\": %d, \"khronos\": %s}\n", props.deviceName,
           (int)getpid(), (unsigned long long)result->presents,
           (kept - 1) * 1e9 / (double)(last - first),
           result->inside[result->presents / 2], messages, khronos ? "true" : "false");
    return 0;
}
