// Has the kernel answer the program that moves graphics memory as other versions of Linux do, for
// tests/suspend_vram.py. Loaded with LD_PRELOAD; the stand-in for the game gets the kernel's own answers.
//
// $OLD_KERNEL has some of these words:
//   addresses   GPU addresses without their upper bits: before Linux 6.18.65, 7.3.5 and 7.4
//   alignment   the alignment of a listed buffer in pages: before Linux 6.18.59, 7.2.13 and 7.3
// and these, which no Linux does that we know:
//   garbled     GPU addresses in pages
//   no-upper    no buffer can be mapped in the upper half of the addresses
//   no-hidden   no buffer can be made that the CPU cannot see, as Mesa has some
// To $OLD_KERNEL_LOG goes a line for each buffer that is made: its size, alignment and flags.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <drm/amdgpu_drm.h>
#include <errno.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int does(const char *word) {
    const char *words = getenv("OLD_KERNEL");
    return words && strstr(words, word);
}

int ioctl(int fd, unsigned long request, ...) {
    static int (*kernel)(int, unsigned long, void *);
    if (!kernel) *(void **)&kernel = dlsym(RTLD_NEXT, "ioctl");
    va_list list;
    va_start(list, request);
    void *argument = va_arg(list, void *);
    va_end(list);
    if (strcmp(program_invocation_short_name, "vram_move")) return kernel(fd, request, argument);

    struct drm_amdgpu_gem_op *op = argument;
    struct drm_amdgpu_gem_list_handles *all = argument;
    uint32_t room = 0;
    if (request == DRM_IOCTL_AMDGPU_GEM_OP) room = op->num_entries;
    if (request == DRM_IOCTL_AMDGPU_GEM_LIST_HANDLES) room = all->num_entries;
    if (request == DRM_IOCTL_AMDGPU_GEM_VA) {
        struct drm_amdgpu_gem_va *va = argument;
        if (does("no-upper") && va->operation == AMDGPU_VA_OP_MAP && va->va_address >> 63) return errno = EINVAL, -1;
    }
    if (request == DRM_IOCTL_AMDGPU_GEM_CREATE) {
        struct drm_amdgpu_gem_create_in *make = argument;
        if (does("no-hidden") && make->domain_flags & AMDGPU_GEM_CREATE_NO_CPU_ACCESS) return errno = EINVAL, -1;
        FILE *log = getenv("OLD_KERNEL_LOG") ? fopen(getenv("OLD_KERNEL_LOG"), "a") : 0;
        if (log) {
            fprintf(log, "%llu %llu %llu\n", make->bo_size, make->alignment, make->domain_flags);
            fclose(log);
        }
    }
    int done = kernel(fd, request, argument);
    if (done) return done;
    if (request == DRM_IOCTL_AMDGPU_GEM_OP && op->op == AMDGPU_GEM_OP_GET_MAPPING_INFO && op->num_entries <= room) {
        struct drm_amdgpu_gem_vm_entry *maps = (void *)(uintptr_t)op->value;
        for (uint32_t i = 0; i < op->num_entries; i++) {
            if (does("addresses")) maps[i].addr &= 0xffffffffffffull;
            if (does("garbled")) maps[i].addr >>= 12;
        }
    }
    if (request == DRM_IOCTL_AMDGPU_GEM_LIST_HANDLES && all->num_entries <= room && does("alignment")) {
        struct drm_amdgpu_gem_list_handles_entry *buffers = (void *)(uintptr_t)all->entries;
        for (uint32_t i = 0; i < all->num_entries; i++) buffers[i].alignment >>= 12;
    }
    return done;
}
