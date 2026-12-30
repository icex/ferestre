// What whole.rs and card_notes.c take for granted about files of buffers (dma-bufs) and of
// syncobjs, asked of a real kernel. Any card will do, as this is not the driver's part: it makes one small
// buffer and a few syncobjs of its own, and gives the card no work.
//
//   kernel-files [/dev/dri/renderD128] [--hold]
//
// With --hold it keeps such files open, for a room to keep them (in-room.sh), and says every
// second what each descriptor is.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/kcmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include <drm/drm.h>
#include <drm/i915_drm.h>
#include <drm/amdgpu_drm.h>

#define CHECK(what) ((what) ? (void)0 : (printf("NOT SO, line %d: %s (%s)\n", __LINE__, #what, strerror(errno)), exit(1)))

static uint32_t buffer(int fd)
{
    struct drm_i915_gem_create intel = { .size = 4096 };
    union drm_amdgpu_gem_create amd = { .in = { 4096, 4096, AMDGPU_GEM_DOMAIN_GTT, 0 } };
    char name[16] = { 0 };
    struct drm_version version = { .name = name, .name_len = 15 };
    CHECK(!ioctl(fd, DRM_IOCTL_VERSION, &version));
    if (!strcmp(name, "amdgpu")) { CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_GEM_CREATE, &amd)); return amd.out.handle; }
    if (!strcmp(name, "i915")) { CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_CREATE, &intel)); return intel.handle; }
    printf("SKIPPED: a card with the driver %s\n", name);
    exit(77);
}
static int file_of(int fd, uint32_t handle)
{
    struct drm_prime_handle it = { .handle = handle, .flags = DRM_CLOEXEC | DRM_RDWR };
    CHECK(!ioctl(fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &it));
    return it.fd;
}
static uint32_t handle_of(int fd, int file)
{
    struct drm_prime_handle it = { .fd = file };
    CHECK(!ioctl(fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &it));
    return it.handle;
}
static uint32_t sync_new(int fd)
{
    struct drm_syncobj_create it = { 0 };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &it));
    return it.handle;
}
static int sync_file(int fd, uint32_t handle)
{
    struct drm_syncobj_handle it = { .handle = handle };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &it));
    return it.fd;
}
static uint32_t sync_in(int fd, int file)
{
    struct drm_syncobj_handle it = { .fd = file };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &it));
    return it.handle;
}
static void sync_end(int fd, uint32_t handle)
{
    struct drm_syncobj_destroy it = { handle, 0 };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_DESTROY, &it));
}
static void signal_at(int fd, uint32_t handle, uint64_t at)
{
    struct drm_syncobj_timeline_array it = { (uintptr_t)&handle, (uintptr_t)&at, 1, 0 };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &it));
}
static uint64_t point(int fd, uint32_t handle)
{
    uint64_t at = 0;
    struct drm_syncobj_timeline_array it = { (uintptr_t)&handle, (uintptr_t)&at, 1, 0 };
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &it));
    return at;
}
static long field(int file, const char *name)
{
    char path[64], line[256];
    long number = -1;
    snprintf(path, sizeof path, "/proc/self/fdinfo/%d", file);
    FILE *info = fopen(path, "r");
    while (fgets(line, sizeof line, info)) if (!strncmp(line, name, strlen(name))) number = atol(line + strlen(name));
    fclose(info);
    CHECK(number >= 0);
    return number;
}
static int is_link(int file, const char *wanted)
{
    char path[64], link[128] = { 0 };
    snprintf(path, sizeof path, "/proc/self/fd/%d", file);
    return readlink(path, link, sizeof link - 1) > 0 && !strncmp(link, wanted, strlen(wanted));
}
static int same(int one, int other) { return !syscall(SYS_kcmp, getpid(), getpid(), KCMP_FILE, (long)one, (long)other); }

int main(int count, char **args)
{
    const char *node = "/dev/dri/renderD128";
    int hold = 0;
    for (int i = 1; i < count; i++) if (!strcmp(args[i], "--hold")) hold = 1; else node = args[i];
    int card = open(node, O_RDWR | O_CLOEXEC), other = open(node, O_RDWR | O_CLOEXEC);
    CHECK(card >= 0 && other >= 0);

    // One buffer is one file, whoever asks and however often. The kernel counts who has it.
    uint32_t mine = buffer(card), second = buffer(card);
    int file = file_of(card, mine), unlike = file_of(card, second);
    long alone = field(file, "count:");
    CHECK(is_link(file, "/dmabuf:") && field(unlike, "count:") == alone && field(unlike, "ino:") != field(file, "ino:"));
    int again = file_of(card, mine);
    CHECK(same(file, again) && field(again, "ino:") == field(file, "ino:") && field(file, "count:") == alone + 1);
    int copy = dup(file);
    CHECK(field(file, "count:") == alone + 2);
    CHECK(handle_of(card, file) == mine && field(file, "count:") == alone + 2);
    // Another card file, as a desktop has one, counts for as long as it has the buffer.
    uint32_t theirs = handle_of(other, file);
    CHECK(field(file, "count:") == alone + 3);
    CHECK(handle_of(other, file) == theirs && field(file, "count:") == alone + 3);
    struct drm_gem_close end = { theirs, 0 };
    CHECK(!ioctl(other, DRM_IOCTL_GEM_CLOSE, &end) && field(file, "count:") == alone + 2);
    int ends[2];
    CHECK(!pipe(ends));
    pid_t child = fork();
    if (!child) { char byte; close(ends[1]); _exit(read(ends[0], &byte, 1)); }
    CHECK(field(file, "count:") == alone + 2 + 3); // file, again and copy, in another process
    close(ends[1]); close(ends[0]);
    CHECK(waitpid(child, 0, 0) == child && field(file, "count:") == alone + 2);

    // A syncobj gets a new number each time it is taken in, and a new file each time it is given out.
    uint32_t first = sync_new(card);
    int out = sync_file(card, first), out2 = sync_file(card, first);
    CHECK(is_link(out, "anon_inode:") && is_link(out, "anon_inode:syncobj_file"));
    uint32_t alias = sync_in(card, out);
    CHECK(alias != first && !same(out, out2) && same(out, dup(out)));
    signal_at(card, alias, 7);
    CHECK(point(card, first) == 7);
    uint32_t far = sync_in(other, out2);
    signal_at(other, far, 9);
    CHECK(point(card, first) == 9 && point(card, alias) == 9);
    uint32_t apart = sync_new(card);
    CHECK(apart == alias + 1);
    sync_end(card, first);
    CHECK(point(card, alias) == 9 && sync_new(card) == first); // the lowest number is next
    signal_at(card, alias, 11);
    CHECK(point(other, far) == 11);
    printf("kernel files: good, a buffer that is not shared has %ld\n", alone);
    fflush(stdout);
    (void)copy;
    while (hold--) for (int i = 0; i < 600; i++) {
        printf("card %d, picture %d, syncobj %d, count %ld\n", is_link(card, "/dev/dri"), is_link(file, "/dmabuf:"),
            is_link(out, "anon_inode:syncobj_file"), field(file, "ino:"));
        fflush(stdout);
        sleep(1);
    }
    return 0;
}
