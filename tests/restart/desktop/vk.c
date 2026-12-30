/* Vulkan with the ordinary answers to them: vk.exe LOG [hdr] [present-wait]. Clears the picture to a changing color. */
#define VK_USE_PLATFORM_WIN32_KHR
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
static FILE *lg; static void say(const char *f, ...) { va_list a; fprintf(lg, "%lu ", GetTickCount()); va_start(a, f); vfprintf(lg, f, a); va_end(a); fputc('\n', lg); fflush(lg); }
#define CK(x) do { VkResult r_ = (x); if (r_) { say("FAILED %s: %d", #x, r_); exit(3); } } while (0)
static VkInstance in; static VkPhysicalDevice pd; static VkDevice dev; static VkSurfaceKHR surf; static VkSwapchainKHR sc; static VkQueue q; static VkCommandPool cp; static VkCommandBuffer cb[8]; static VkSemaphore acq[8], done[16]; static VkFence fe[8]; static VkImage im[16]; static uint32_t n, w, h; static VkFormat fmt; static VkColorSpaceKHR space; static int hdr, wait_, vsync; static PFN_vkWaitForPresentKHR wfp;
static LRESULT CALLBACK proc(HWND a, UINT m, WPARAM b, LPARAM c) { if (m == WM_CLOSE) exit(0); if (m == WM_SIZE) say("message size %d %d", LOWORD(c), HIWORD(c)); if (m == WM_KEYDOWN) say("key %02x", (int)b); if (m == WM_DISPLAYCHANGE) say("message display %d %d", LOWORD(c), HIWORD(c)); return DefWindowProcA(a, m, b, c); }
static int swap(void)
{
    VkSurfaceCapabilitiesKHR ca; VkSurfaceFormatKHR f[128]; uint32_t i, c = 128; VkSwapchainKHR old = sc; VkBool32 ok = 0; VkPresentModeKHR pm[8]; VkResult r; vkDeviceWaitIdle(dev);
    CK(vkGetPhysicalDeviceSurfaceSupportKHR(pd, 0, surf, &ok)); r = vkGetPhysicalDeviceSurfaceFormatsKHR(pd, surf, &c, f); if (r < 0) CK(r); i = 8; r = vkGetPhysicalDeviceSurfacePresentModesKHR(pd, surf, &i, pm); if (r < 0) CK(r); CK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(pd, surf, &ca)); if (!ca.currentExtent.width) return 0;
    fmt = 0; for (i = 0; i < c; i++) if (hdr ? f[i].colorSpace == VK_COLOR_SPACE_HDR10_ST2084_EXT : f[i].colorSpace == 0 && f[i].format == VK_FORMAT_B8G8R8A8_UNORM) { fmt = f[i].format; space = f[i].colorSpace; } if (!fmt) { say("no format, %u others", c); fmt = VK_FORMAT_B8G8R8A8_UNORM; space = 0; }
    VkSwapchainCreateInfoKHR ci = {VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, 0, 0, surf, ca.minImageCount + 1, fmt, space, ca.currentExtent, 1, VK_IMAGE_USAGE_TRANSFER_DST_BIT, 0, 0, 0, ca.currentTransform, VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, vsync ? VK_PRESENT_MODE_FIFO_KHR : VK_PRESENT_MODE_MAILBOX_KHR, 1, old};
    CK(vkCreateSwapchainKHR(dev, &ci, 0, &sc)); if (old) vkDestroySwapchainKHR(dev, old, 0); n = 16; CK(vkGetSwapchainImagesKHR(dev, sc, &n, im)); w = ca.currentExtent.width; h = ca.currentExtent.height; say("swapchain %ux%u format %d space %d", w, h, fmt, space); return 1;
}
int main(int c, char **v)
{
    lg = fopen(v[1], "a"); for (int i = 2; i < c; i++) { hdr |= !strcmp(v[i], "hdr"); wait_ |= !strcmp(v[i], "present-wait"); vsync |= !strcmp(v[i], "vsync"); }
    WNDCLASSA k = {0}; k.lpfnWndProc = proc; k.lpszClassName = "vk"; RegisterClassA(&k); HWND hw = CreateWindowA("vk", "Vulkan", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 60, 60, 660, 500, 0, 0, 0, 0);
    const char *ie[] = {"VK_KHR_surface", "VK_KHR_win32_surface", "VK_EXT_swapchain_colorspace"}, *de[] = {"VK_KHR_swapchain", "VK_KHR_present_id", "VK_KHR_present_wait"}; VkApplicationInfo ai = {VK_STRUCTURE_TYPE_APPLICATION_INFO, 0, 0, 0, 0, 0, VK_API_VERSION_1_1}; VkInstanceCreateInfo ic = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, 0, 0, &ai, 0, 0, 3, ie}; CK(vkCreateInstance(&ic, 0, &in)); uint32_t one = 1; vkEnumeratePhysicalDevices(in, &one, &pd);
    float p = 1; VkDeviceQueueCreateInfo qc = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, 0, 0, 0, 1, &p}; VkPhysicalDevicePresentWaitFeaturesKHR pw = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR, 0, 1}; VkPhysicalDevicePresentIdFeaturesKHR pi = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR, &pw, 1}; VkDeviceCreateInfo dc = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, wait_ ? &pi : 0, 0, 1, &qc, 0, 0, wait_ ? 3 : 1, de}; CK(vkCreateDevice(pd, &dc, 0, &dev)); vkGetDeviceQueue(dev, 0, 0, &q); wfp = (void *)vkGetDeviceProcAddr(dev, "vkWaitForPresentKHR");
    VkWin32SurfaceCreateInfoKHR wi = {VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR, 0, 0, 0, hw}; CK(vkCreateWin32SurfaceKHR(in, &wi, 0, &surf)); VkCommandPoolCreateInfo pc = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, 0, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT}; CK(vkCreateCommandPool(dev, &pc, 0, &cp)); VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, 0, cp, 0, 8}; CK(vkAllocateCommandBuffers(dev, &ca, cb));
    VkSemaphoreCreateInfo si = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO}; VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, 0, 1}; for (int i = 0; i < 16; i++) { vkCreateSemaphore(dev, &si, 0, &done[i]); if (i < 8) { vkCreateSemaphore(dev, &si, 0, &acq[i]); vkCreateFence(dev, &fi, 0, &fe[i]); } }
    while (!swap()) Sleep(20); uint64_t f = 0, id = 0; DWORD last = GetTickCount(), sec = last; unsigned cnt = 0, outs = 0;
    for (;; f++)
    {
        MSG m; while (PeekMessageA(&m, 0, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageA(&m); } int s = f % 4; uint32_t i; VkResult r;
        CK(vkWaitForFences(dev, 1, &fe[s], 1, 20000000000ull)); r = vkAcquireNextImageKHR(dev, sc, 20000000000ull, acq[s], 0, &i);
        if (r == VK_ERROR_OUT_OF_DATE_KHR) { say("acquire: out of date"); outs++; while (!swap()) Sleep(20); continue; } if (r && r != VK_SUBOPTIMAL_KHR) CK(r);
        vkResetFences(dev, 1, &fe[s]); VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO}; vkBeginCommandBuffer(cb[s], &bi); VkImageSubresourceRange rg = {1, 0, 1, 0, 1}; VkImageMemoryBarrier b = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, 0, 0, VK_ACCESS_TRANSFER_WRITE_BIT, 0, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, 0, im[i], rg}; vkCmdPipelineBarrier(cb[s], VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, 0, 0, 0, 1, &b); VkClearColorValue cv = {{0.9f, 0.3f + 0.2f * ((f / 30) % 2), 0.1f, 1}}; vkCmdClearColorImage(cb[s], im[i], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &cv, 1, &rg); b.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT; b.dstAccessMask = 0; b.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL; b.newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR; vkCmdPipelineBarrier(cb[s], VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0, 0, 0, 0, 0, 1, &b); vkEndCommandBuffer(cb[s]);
        VkPipelineStageFlags st = VK_PIPELINE_STAGE_TRANSFER_BIT; VkSubmitInfo su = {VK_STRUCTURE_TYPE_SUBMIT_INFO, 0, 1, &acq[s], &st, 1, &cb[s], 1, &done[i]}; CK(vkQueueSubmit(q, 1, &su, fe[s])); id++; VkPresentIdKHR pid = {VK_STRUCTURE_TYPE_PRESENT_ID_KHR, 0, 1, &id}; VkPresentInfoKHR pr = {VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, wait_ ? &pid : 0, 1, &done[i], 1, &sc, &i}; r = vkQueuePresentKHR(q, &pr);
        if (wait_ && r >= 0) { VkResult x = wfp(dev, sc, id, 20000000000ull); if (x == VK_ERROR_OUT_OF_DATE_KHR) say("present wait: out of date"); else if (x < 0 || x == VK_TIMEOUT) say("present wait: %d", x); }
        cnt++; DWORD t = GetTickCount(); if (t - last > 700) say("%lu ms without a picture", t - last); last = t; if (t - sec > 2000) { say("frame %llu, %u per second", f, cnt * 1000 / (t - sec)); sec = t; cnt = 0; }
        if (r == VK_ERROR_OUT_OF_DATE_KHR || r == VK_SUBOPTIMAL_KHR) { if (r != VK_SUBOPTIMAL_KHR) { say("present: out of date"); outs++; } while (!swap()) Sleep(20); } else if (r) CK(r);
    }
}
