// A program that has real state on an AMD card, through the kernel's calls alone, and goes
// on with it round after round. In each, the compute engine makes one buffer out of
// another, and the copy engine brings a part of it back, which goes into a hash. The
// same hashes come from `--cpu`, which uses no card.
//
// It has: buffers in the card's memory and in the computer's, some that belong to the
// address space, one packed description (metadata); mappings in the upper half of the
// addresses and one buffer in two pieces, the wrong way round, below; two contexts
// with a free number before each; syncobjs with free numbers between them, among them a
// timeline that begins at a high point; a user fence; a sparse range that has memory
// in one part, and one that has none, which are both read in every round.
//
//   --lent           the buffer that both sides copy through is memory of its own that it
//                    lends to the card, and one context has a low priority
//   --limits         two more threads wait in the driver for what never comes, and look
//                    at whether that ends when they said, on their own clock
//   --short N        N threads wait as well, 50 microseconds each time, so some are stopped just before
//   --maps N         N threads map buffers all the time: one that is mapped already, and new ones
//   --rest N         and rest up to N microseconds after each
//   --shares WHAT    it has a syncobj (`sync`) or a buffer (`file`) that it has made a file of; or a syncobj
//                    that came from another card file (`other`)
//   --leaves WHAT    it has closed a buffer and sees its memory still (`buffer`), or has given memory back that it had
//                    lent to the card, which the card does not use any more (`memory`)
//   --window PATH    it shows pictures as Mesa does on Wayland: each is a buffer that is open as a file too,
//                    with a timeline for when it is drawn and one for when it may be used again. Each timeline
//                    is open as a file and has two numbers. The desktop at the socket PATH has them all.
//   --lets-go N      after N rounds it has no desktop any more, but goes on to draw in its old pictures
//   --desktop PATH   be that desktop, until the program goes. With `--keeps` it holds on to the pictures
//   --low-at ADDR    where the buffer in the lower half of the addresses is, and after it an empty sparse range
//   --by-copy        and one more, which it has changed by a copy of the descriptor since, so that a part of it is no range now
//   --many N         and N more buffers, half of them mapped by the processor, in 4 pieces each. What is in
//                    them is looked at in the end
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <getopt.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <poll.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <drm/amdgpu_drm.h>
#include "mix.h"
#include "mix-code.h" // mix_code[], RSRC1, RSRC2, RSRC3

#define STRIPE (1u << 20)
#define TIMELINE 0x123456789ull
enum { COMPUTE = AMDGPU_HW_IP_COMPUTE, DMA = AMDGPU_HW_IP_DMA };
enum { BY_SYNC, BY_FENCE, BY_MEMORY };
static int fd = -1, how_wait = BY_SYNC, pause_ms, lends, limits, shorts, mappers, rests, many, lets_go, by_copy;
static uint64_t low_at = 0x200000000;
static const char *window;
static const char *shares = "", *leaves = "";
static uint32_t seed = 1, rounds = 100, every = 10, loops = 64, words = 16u << 18;

static void die(const char *what)
{
    printf("FAILED: %s: %s\n", what, strerror(errno));
    fflush(stdout);
    exit(1);
}
static int call(unsigned long request, void *argument)
{
    int done;
    do done = ioctl(fd, request, argument); while (done && (errno == EINTR || errno == EAGAIN));
    return done;
}
static uint64_t in(double seconds)
{
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000000000ull + now.tv_nsec + (uint64_t)(seconds * 1e9);
}

struct buffer { uint32_t handle; uint64_t size, va; void *cpu; };
enum { R = AMDGPU_VM_PAGE_READABLE, W = AMDGPU_VM_PAGE_WRITEABLE, X = AMDGPU_VM_PAGE_EXECUTABLE };

static void va(uint32_t handle, uint32_t operation, uint32_t flags, uint64_t addr, uint64_t offset, uint64_t size)
{
    struct drm_amdgpu_gem_va it = { .handle = handle, .operation = operation, .flags = flags,
        .va_address = addr, .offset_in_bo = offset, .map_size = size };
    if (call(DRM_IOCTL_AMDGPU_GEM_VA, &it)) die("mapping");
}
static uint32_t create(uint64_t size, uint64_t domains, uint64_t flags)
{
    union drm_amdgpu_gem_create it = { .in = { size, 65536, domains, flags } };
    if (call(DRM_IOCTL_AMDGPU_GEM_CREATE, &it)) die("buffer");
    return it.out.handle;
}
static struct buffer make(uint64_t size, uint64_t domains, uint64_t flags, uint64_t addr, uint32_t access)
{
    struct buffer it = { create(size, domains, flags), size, addr, 0 };
    if (addr) va(it.handle, AMDGPU_VA_OP_MAP, access, addr, 0, size);
    if (flags & AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED) {
        union drm_amdgpu_gem_mmap map = { .in = { it.handle } };
        if (call(DRM_IOCTL_AMDGPU_GEM_MMAP, &map)) die("place of a buffer");
        it.cpu = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.out.addr_ptr);
        if (it.cpu == MAP_FAILED) die("mmap");
    }
    return it;
}
// The same out of the program's own memory.
static struct buffer lend(uint64_t size, uint64_t addr, uint32_t access)
{
    struct buffer it = { 0, size, addr, mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
    if (it.cpu == MAP_FAILED) die("memory");
    memset(it.cpu, 0, size);
    struct drm_amdgpu_gem_userptr ask = { .addr = (uintptr_t)it.cpu, .size = size,
        .flags = AMDGPU_GEM_USERPTR_ANONONLY | AMDGPU_GEM_USERPTR_REGISTER | AMDGPU_GEM_USERPTR_VALIDATE };
    if (call(DRM_IOCTL_AMDGPU_GEM_USERPTR, &ask)) die("lending memory");
    it.handle = ask.handle;
    va(it.handle, AMDGPU_VA_OP_MAP, access, addr, 0, size);
    return it;
}
static void close_buffer(uint32_t handle)
{
    struct drm_gem_close it = { handle };
    call(DRM_IOCTL_GEM_CLOSE, &it);
}
static uint32_t context(int priority)
{
    union drm_amdgpu_ctx it = { .in = { .op = AMDGPU_CTX_OP_ALLOC_CTX, .priority = priority } };
    if (call(DRM_IOCTL_AMDGPU_CTX, &it)) die("context");
    return it.out.alloc.ctx_id;
}
static void free_context(uint32_t id)
{
    union drm_amdgpu_ctx it = { .in = { .op = AMDGPU_CTX_OP_FREE_CTX, .ctx_id = id } };
    call(DRM_IOCTL_AMDGPU_CTX, &it);
}
static uint32_t syncobj(uint32_t flags)
{
    struct drm_syncobj_create it = { 0, flags };
    if (call(DRM_IOCTL_SYNCOBJ_CREATE, &it)) die("syncobj");
    return it.handle;
}
static void destroy(uint32_t handle)
{
    struct drm_syncobj_destroy it = { handle, 0 };
    call(DRM_IOCTL_SYNCOBJ_DESTROY, &it);
}

static uint32_t timeline, binary, compute, dma;
static struct buffer a, b, bound, staging, seen, fence, code, ib, low;
static uint64_t high, range1, range2, point = TIMELINE;

// The pictures of a window, as Mesa's `wsi_create_image_explicit_sync_drm` makes them.
enum { PICTURES = 4 };
struct picture {
    struct buffer bo;
    int file, ready_file, free_file;
    uint32_t ready, ready_too, free, free_too;
    uint64_t point;
};
static struct picture pictures[PICTURES];
static int desktop = -1;
static struct picture *draws; // what the next work draws to

static int file_of_sync(uint32_t handle)
{
    struct drm_syncobj_handle it = { .handle = handle };
    if (call(DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &it)) die("a syncobj as a file");
    return it.fd;
}
static uint32_t sync_of_file(int file)
{
    struct drm_syncobj_handle it = { .fd = file };
    if (call(DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &it)) die("a syncobj of a file");
    return it.handle;
}
static uint64_t reached(uint32_t handle)
{
    uint64_t at = 0;
    struct drm_syncobj_timeline_array it = { (uintptr_t)&handle, (uintptr_t)&at, 1, 0 };
    if (call(DRM_IOCTL_SYNCOBJ_QUERY, &it)) die("where a timeline is");
    return at;
}
static void signal_at(uint32_t handle, uint64_t at)
{
    struct drm_syncobj_timeline_array it = { (uintptr_t)&handle, (uintptr_t)&at, 1, 0 };
    if (call(DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &it)) die("a point of a timeline");
}
static int await(uint32_t handle, uint64_t at, double seconds)
{
    struct drm_syncobj_timeline_wait it = { .handles = (uintptr_t)&handle, .points = (uintptr_t)&at,
        .timeout_nsec = in(seconds), .count_handles = 1, .flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT };
    return call(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &it);
}
static struct sockaddr_un at_path(const char *path)
{
    struct sockaddr_un it = { AF_UNIX, "" };
    snprintf(it.sun_path, sizeof it.sun_path, "%s", path);
    return it;
}
static ssize_t send_files(int line, int files[3], int get)
{
    union { char room[CMSG_SPACE(3 * sizeof(int))]; struct cmsghdr head; } control = { 0 };
    uint32_t number = 0;
    struct iovec body = { &number, sizeof number };
    struct msghdr it = { .msg_iov = &body, .msg_iovlen = 1, .msg_control = &control, .msg_controllen = sizeof control };
    if (get) {
        ssize_t size = recvmsg(line, &it, MSG_CMSG_CLOEXEC);
        if (size > 0) memcpy(files, CMSG_DATA(CMSG_FIRSTHDR(&it)), 3 * sizeof(int));
        return size;
    }
    control.head = (struct cmsghdr){ CMSG_LEN(3 * sizeof(int)), SOL_SOCKET, SCM_RIGHTS };
    memcpy(CMSG_DATA(&control.head), files, 3 * sizeof(int));
    return sendmsg(line, &it, 0);
}
static void open_window(void)
{
    struct sockaddr_un to = at_path(window);
    desktop = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    if (connect(desktop, (void *)&to, sizeof to)) die(window);
    for (int i = 0; i < PICTURES; i++) {
        struct picture *it = &pictures[i];
        // As RADV's: the program cannot map it, and it is not of the address space.
        it->bo = make(STRIPE, AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_NO_CPU_ACCESS | AMDGPU_GEM_CREATE_EXPLICIT_SYNC,
            high + 0xb0000000 + i * 0x1000000ull, R | W);
        struct drm_amdgpu_gem_metadata meta = { it->bo.handle, AMDGPU_GEM_METADATA_OP_SET_METADATA, { 0, 0x123, 8, { 5, i } } };
        if (call(DRM_IOCTL_AMDGPU_GEM_METADATA, &meta)) die("metadata of a picture");
        struct drm_prime_handle file = { .handle = it->bo.handle, .flags = DRM_CLOEXEC | DRM_RDWR };
        if (call(DRM_IOCTL_PRIME_HANDLE_TO_FD, &file)) die("a picture as a file");
        it->file = file.fd;
        it->ready = syncobj(0); it->free = syncobj(0);
        it->ready_file = file_of_sync(it->ready); it->free_file = file_of_sync(it->free);
        it->ready_too = sync_of_file(it->ready_file); it->free_too = sync_of_file(it->free_file);
        if (send_files(desktop, (int[]){ it->file, it->ready_file, it->free_file }, 0) < 0) die("showing pictures");
    }
}
static void close_window(void)
{
    close(desktop);
    desktop = -1;
    printf("the window has let go\n");
    fflush(stdout);
}
// All of it is still what it was, for whoever looks: the files, both numbers, and whether they are the same.
static void look_at_window(void)
{
    for (int i = 0; i < PICTURES; i++) {
        struct picture *it = &pictures[i];
        struct drm_prime_handle file = { .fd = it->file };
        if (call(DRM_IOCTL_PRIME_FD_TO_HANDLE, &file) || file.handle != it->bo.handle) { errno = EIO; die("the file of a picture"); }
        uint64_t at = reached(it->ready) + 1000;
        if (reached(it->ready_too) + 1000 != at || at < 1000 + it->point) { errno = EIO; die("the timeline of a picture"); }
        signal_at(it->ready_too, at);
        uint32_t third = sync_of_file(it->ready_file);
        if (reached(it->ready) != at || reached(third) != at) { errno = EIO; die("a syncobj with two numbers"); }
        destroy(third);
        at = reached(it->free_too) + 5;
        signal_at(it->free, at);
        third = sync_of_file(it->free_file);
        if (reached(it->free_too) != at || reached(third) != at) { errno = EIO; die("the other syncobj with two numbers"); }
        destroy(third);
    }
}
static void end_window(void)
{
    if (desktop >= 0) close_window();
    for (int i = 0; i < PICTURES; i++) {
        struct picture *it = &pictures[i];
        destroy(it->ready); destroy(it->ready_too); destroy(it->free); destroy(it->free_too);
        close(it->ready_file); close(it->free_file); close(it->file);
        close_buffer(it->bo.handle);
    }
}
// The other side: it has a card file of its own, and says of each picture at once that it was seen.
static int be_desktop(const char *path, const char *node, int keeps)
{
    struct sockaddr_un here = at_path(path);
    int door = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    unlink(path);
    if (bind(door, (void *)&here, sizeof here) || listen(door, 4)) die(path);
    fd = open(node, O_RDWR | O_CLOEXEC);
    if (fd < 0) die(node);
    for (int line; (line = accept(door, 0, 0)) >= 0; close(line)) {
        uint32_t of[PICTURES][3];
        uint64_t seen[PICTURES] = { 0 };
        int count = 0, frames = 0;
        for (;;) {
            struct pollfd there = { line, POLLIN, 0 };
            if (poll(&there, 1, 1) > 0) {
                int files[3];
                if (send_files(line, files, 1) <= 0) break;
                struct drm_prime_handle file = { .fd = files[0] };
                if (call(DRM_IOCTL_PRIME_FD_TO_HANDLE, &file)) die("a picture of the program");
                of[count][0] = file.handle;
                of[count][1] = sync_of_file(files[1]);
                of[count++][2] = sync_of_file(files[2]);
                for (int i = 0; i < 3; i++) close(files[i]);
            }
            for (int i = 0; i < count; i++) {
                uint64_t at = reached(of[i][1]);
                if (at <= seen[i]) continue;
                signal_at(of[i][2], seen[i] = at);
                frames++;
            }
        }
        // It takes its time.
        usleep(300000);
        for (int i = 0; i < count; i++) {
            if (!keeps) close_buffer(of[i][0]);
            destroy(of[i][1]); destroy(of[i][2]);
        }
        printf("desktop: %d pictures shown%s\n", frames, keeps ? ", and kept" : "");
        fflush(stdout);
    }
    return 0;
}

static uint64_t submit(uint32_t ctx, uint32_t ip, uint32_t flags, uint64_t at, uint32_t bytes, uint32_t uf)
{
    // As RADV does: only what does not belong to the address space is in the list.
    uint32_t handles[] = { staging.handle, seen.handle, fence.handle, ib.handle, code.handle, low.handle, draws ? draws->bo.handle : 0 };
    struct drm_amdgpu_bo_list_entry list[7];
    uint32_t count = draws ? 7 : 6;
    for (uint32_t i = 0; i < count; i++) list[i] = (struct drm_amdgpu_bo_list_entry){ handles[i], 0 };
    struct drm_amdgpu_bo_list_in all = { ~0u, ~0u, count, sizeof list[0], (uintptr_t)list };
    struct drm_amdgpu_cs_chunk_ib work = { .flags = flags, .va_start = at, .ib_bytes = bytes, .ip_type = ip };
    struct drm_amdgpu_cs_chunk_fence user = { fence.handle, uf };
    struct drm_amdgpu_cs_chunk_syncobj after = { timeline, 0, point };
    struct drm_amdgpu_cs_chunk_syncobj then[3] = { { timeline, 0, point + 1 }, { binary, 0, 0 } };
    if (draws) then[2] = (struct drm_amdgpu_cs_chunk_syncobj){ draws->ready, 0, ++draws->point };
    struct drm_amdgpu_cs_chunk chunk[] = {
        { AMDGPU_CHUNK_ID_IB, sizeof work / 4, (uintptr_t)&work },
        { AMDGPU_CHUNK_ID_FENCE, sizeof user / 4, (uintptr_t)&user },
        { AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_WAIT, sizeof after / 4, (uintptr_t)&after },
        { AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_SIGNAL, (draws ? 3 : 2) * sizeof then[0] / 4, (uintptr_t)then },
        { AMDGPU_CHUNK_ID_BO_HANDLES, sizeof all / 4, (uintptr_t)&all },
    };
    uint64_t chunks[5];
    for (int i = 0; i < 5; i++) chunks[i] = (uintptr_t)&chunk[i];
    union drm_amdgpu_cs it = { .in = { ctx, 0, 5, 0, (uintptr_t)chunks } };
    if (call(DRM_IOCTL_AMDGPU_CS, &it)) die("work for the card");
    draws = 0;
    point++;
    return it.out.handle;
}

// Wait for work number `number`.
static void wait_for(uint32_t ctx, uint32_t ip, uint64_t number, uint32_t uf)
{
    volatile uint64_t *memory = (uint64_t *)((char *)fence.cpu + uf);
    if (how_wait == BY_MEMORY) {
        // As radeonsi does, but not RADV.
        for (uint64_t end = in(10); *memory < number;) if (in(0) > end) { errno = ETIME; die("user fence"); }
        return;
    }
    if (how_wait == BY_FENCE) {
        union drm_amdgpu_wait_cs it = { .in = { number, in(10), ip, 0, 0, ctx } };
        // A number of the old context: that work had ended.
        if (call(DRM_IOCTL_AMDGPU_WAIT_CS, &it)) {
            if (errno != EINVAL) die("fence");
            printf("note: the kernel does not know number %llu\n", (unsigned long long)number);
        } else if (it.out.status) { errno = ETIME; die("fence"); }
        return;
    }
    struct drm_syncobj_timeline_wait it = { .handles = (uintptr_t)&timeline, .points = (uintptr_t)&point,
        .timeout_nsec = in(10), .count_handles = 1, .flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT };
    if (call(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &it)) die("timeline");
}

static uint32_t *sh(uint32_t *to, uint32_t reg, uint32_t count, const uint32_t *values)
{
    *to++ = 3u << 30 | count << 16 | 0x76 << 8;
    *to++ = (reg - 0xb000) / 4;
    memcpy(to, values, count * 4);
    return to + count;
}
static uint32_t *sh1(uint32_t *to, uint32_t reg, uint32_t value) { return sh(to, reg, 1, &value); }

// The commands of one dispatch, with the registers that RADV sets for one on the
// compute engine of an RX 9000 (`gfx12_init_compute_preamble_state`,
// `radv_emit_compute_shader`, `radv_emit_dispatch_packets`).
static uint32_t commands(uint32_t *at, uint64_t from, uint64_t to, uint32_t key)
{
    uint32_t *it = at;
    uint32_t user[10] = { from, from >> 32, to, to >> 32, range1, range1 >> 32, range2, range2 >> 32, key, loops };
    uint32_t zero[4] = { 0 }, all[2] = { ~0u, ~0u }, threads[3] = { 64, 1, 1 };
    it = sh(it, 0xb810, 3, zero);                 // start
    it = sh(it, 0xb81c, 3, threads);
    it = sh1(it, 0xb82c, 0);                      // performance counters
    it = sh(it, 0xb830, 2, (uint32_t[]){ code.va >> 8, code.va >> 40 & 0xff });
    it = sh(it, 0xb838, 2, zero);                 // address of the packet
    it = sh(it, 0xb848, 2, (uint32_t[]){ RSRC1, RSRC2 });
    it = sh1(it, 0xb854, 0);                      // limits
    it = sh(it, 0xb858, 2, all);                  // engines 0 and 1
    it = sh1(it, 0xb860, 0);                      // scratch
    it = sh(it, 0xb864, 2, all);                  // engines 2 and 3
    it = sh1(it, 0xb88c, 0);                      // 8
    it = sh(it, 0xb890, 4, zero);
    it = sh1(it, 0xb8a0, RSRC3);
    it = sh(it, 0xb8ac, 4, zero);                 // 4 to 7
    it = sh1(it, 0xb9f4, 0);
    it = sh(it, 0xb900, 10, user);
    *it++ = 3u << 30 | 3 << 16 | 0x15 << 8 | 1 << 1;
    *it++ = words / 64;
    *it++ = 1;
    *it++ = 1;
    *it++ = 1 | 1 << 2 | 1 << 6 | 1 << 15;        // on, from 0, in order, waves of 32
    while ((it - at) % 8) *it++ = 0xffff1000;
    return (it - at) * 4;
}
static uint32_t copy(uint32_t *at, uint64_t from, uint64_t to, uint32_t size)
{
    uint32_t it[8] = { 1, size - 1, 0, from, from >> 32, to, to >> 32, 0 };
    memcpy(at, it, sizeof it);
    return sizeof it;
}
static void run_copy(uint64_t from, uint64_t to, uint32_t size)
{
    uint32_t bytes = copy((uint32_t *)ib.cpu + 1024, from, to, size);
    uint64_t number = submit(dma, DMA, 0, ib.va + 4096, bytes, 64);
    wait_for(dma, DMA, number, 64);
}

static void set_up(const char *node)
{
    fd = open(node, O_RDWR | O_CLOEXEC);
    if (fd < 0) die(node);
    struct drm_amdgpu_info_device about = { 0 };
    struct drm_amdgpu_info ask = { .return_pointer = (uintptr_t)&about, .return_size = sizeof about, .query = AMDGPU_INFO_DEV_INFO };
    if (call(DRM_IOCTL_AMDGPU_INFO, &ask)) die("what card it is");
    if (about.family != AMDGPU_FAMILY_GC_12_0_0) { printf("SKIPPED: the shader is for an RX 9000 only\n"); exit(77); }
    high = about.high_va_offset + 0x100000000ull;
    uint64_t size = words * 4ull;
    const uint64_t VRAM = AMDGPU_GEM_DOMAIN_VRAM, GTT = AMDGPU_GEM_DOMAIN_GTT;
    const uint64_t own = AMDGPU_GEM_CREATE_VM_ALWAYS_VALID | AMDGPU_GEM_CREATE_NO_CPU_ACCESS;
    const uint64_t cpu = AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED;

    uint32_t gap1 = create(4096, GTT, 0);
    a = make(size, VRAM, own, high, R | W);
    uint32_t gap2 = create(4096, GTT, 0);
    b = make(size, VRAM | GTT, own, high + 0x40000000, R | W);
    bound = make(BOUND, VRAM, own, 0, 0);
    uint32_t gap3 = create(4096, GTT, 0);
    staging = lends ? lend(STRIPE, high + 0x80000000, R | W) : make(STRIPE, GTT, cpu, high + 0x80000000, R | W);
    seen = make(STRIPE, VRAM, cpu, high + 0x90000000, R | W);
    fence = make(4096, GTT, cpu, 0, 0);
    code = make(65536, VRAM, cpu, high + 0xa0000000, R | X);
    ib = make(65536, GTT, cpu | AMDGPU_GEM_CREATE_CPU_GTT_USWC, high + 0xa1000000, R | X);
    low = make(2 * STRIPE, VRAM, AMDGPU_GEM_CREATE_NO_CPU_ACCESS, 0, 0);
    va(low.handle, AMDGPU_VA_OP_MAP, R | W, low_at, STRIPE, STRIPE);
    va(low.handle, AMDGPU_VA_OP_MAP, R | W, low_at + 3 * STRIPE, 0, STRIPE);
    close_buffer(gap1); close_buffer(gap2); close_buffer(gap3);
    struct drm_amdgpu_gem_metadata meta = { low.handle, AMDGPU_GEM_METADATA_OP_SET_METADATA, { 7, 3, 12, { 1, 2, 3 } } };
    if (call(DRM_IOCTL_AMDGPU_GEM_METADATA, &meta)) die("metadata");

    // As RADV does for a sparse buffer: the range first, then memory in a part of it.
    range1 = high + 0x100000000ull;
    range2 = high + 0x200000000ull;
    va(0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, range1, 0, 64u << 20);
    va(0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, range2, 0, 256u << 20);
    va(0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, low_at + 4 * STRIPE, 0, 64u << 20);
    va(bound.handle, AMDGPU_VA_OP_REPLACE, R | W, range1 + BOUND_AT, 0, BOUND);
    if (by_copy) {
        // The addresses belong to the open card, whatever the number that it is asked by.
        int own = fd;
        uint64_t range3 = high + 0x300000000ull;
        va(0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, range3, 0, 65536);
        fd = dup(own);
        va(0, AMDGPU_VA_OP_CLEAR, 0, range3, 0, 65536);
        va(0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, range3, 0, 32768);
        fd = own;
    }

    uint32_t gone1 = context(0); compute = context(lends ? AMDGPU_CTX_PRIORITY_LOW : 0);
    uint32_t gone2 = context(0); dma = context(0);
    free_context(gone1); free_context(gone2);
    uint32_t out[6];
    for (int i = 0; i < 6; i++) out[i] = syncobj(i == 1 ? DRM_SYNCOBJ_CREATE_SIGNALED : 0);
    timeline = out[3]; binary = out[5];
    destroy(out[0]); destroy(out[4]); // 1 stands signalled, 2 empty
    struct drm_syncobj_timeline_array signal = { (uintptr_t)&timeline, (uintptr_t)&point, 1, 0 };
    if (call(DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &signal)) die("begin of the timeline");

    memset(fence.cpu, 0, 4096);
    memcpy(code.cpu, mix_code, sizeof mix_code);
    uint32_t *to = staging.cpu;
    for (uint32_t at = 0; at < words; at += STRIPE / 4) {
        for (uint32_t i = 0; i < STRIPE / 4; i++) to[i] = first_word(at + i, seed);
        run_copy(staging.va, a.va + at * 4ull, STRIPE);
    }
    for (uint32_t at = 0; at < BOUND / 4; at += STRIPE / 4) {
        for (uint32_t i = 0; i < STRIPE / 4; i++) to[i] = bound_word(at + i, seed);
        run_copy(staging.va, range1 + BOUND_AT + at * 4ull, STRIPE);
    }
    run_copy(staging.va, low_at, STRIPE); // the second half of `bound` stays there
    printf("contexts %u %u, timeline %u, binary %u, buffers %u to %u\n", compute, dma, timeline, binary, a.handle, low.handle);
}

// Wait again and again for a point that never comes.
static volatile int ends;
static void *wait_in_vain(void *seconds)
{
    double limit = *(double *)seconds;
    int count = 0;
    while (!ends) {
        uint64_t never = 1ull << 60, began = in(0);
        struct drm_syncobj_timeline_wait it = { .handles = (uintptr_t)&timeline, .points = (uintptr_t)&never,
            .timeout_nsec = in(limit), .count_handles = 1, .flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT };
        if (!call(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &it) || errno != ETIME) die("a wait that has to end by its limit");
        double took = (in(0) - began) / 1e9;
        // It may have been stopped for a moment, and saved and brought back.
        if (took < limit * 0.99 || took > limit + 2.5) {
            printf("FAILED: a wait of %.6f s took %.6f s\n", limit, took);
            fflush(stdout);
            _exit(1);
        }
        count++;
    }
    printf("%d waits of %.6f s\n", count, limit);
    return 0;
}

// Map a buffer that is mapped already, and one that nobody has seen yet, and look at what is there.
static void *map_again(void *which)
{
    uint32_t me = 0x1000 + (uintptr_t)which, count = 0;
    const uint64_t cpu = AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED;
    struct buffer own = make(4096, AMDGPU_GEM_DOMAIN_GTT, cpu, 0, 0);
    *(volatile uint32_t *)own.cpu = me;
    while (!ends) {
        struct buffer other = { own.handle, 4096, 0, 0 };
        if (count % 2) other.handle = create(4096, AMDGPU_GEM_DOMAIN_GTT, cpu);
        union drm_amdgpu_gem_mmap map = { .in = { other.handle } };
        if (call(DRM_IOCTL_AMDGPU_GEM_MMAP, &map)) die("place of a buffer to map again");
        volatile uint32_t *it = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.out.addr_ptr);
        if (it == MAP_FAILED) die("mapping again");
        if (count % 2) *it = 7;
        if (*it != (count % 2 ? 7 : me) || *(volatile uint32_t *)own.cpu != me) {
            printf("FAILED: thread %x sees %x in what it mapped\n", me, *it);
            fflush(stdout);
            _exit(1);
        }
        munmap((void *)it, 4096);
        if (count++ % 2) close_buffer(other.handle);
        if (rests) usleep(((count * 2654435761u + me * 40503u) >> 8) % rests);
    }
    return 0;
}

static uint64_t hash = 0xcbf29ce484222325ull;

// So many buffers, contents and mapped pieces as a large game has. The descriptions that the
// kernel's lists and ours have to go through count, not the bytes.
// Every other one the processor sees too, in pieces of mappings that were taken apart as real programs do it: the
// kernel maps a buffer only from its start, so there is no other way to a piece from the middle.
enum { WHOLE = 1, READ_ONLY, CLOSED };
enum { PIECES = 5, P = 4096 };
static struct lot { uint32_t handle; int count; struct { char *at; uint8_t kind, page; int of; } piece[PIECES]; } *lots;
static char *whole(uint32_t handle, void *there)
{
    union drm_amdgpu_gem_mmap map = { .in = { handle } };
    if (call(DRM_IOCTL_AMDGPU_GEM_MMAP, &map)) die("place of one of many");
    char *at = mmap(there, 4 * P, PROT_READ | PROT_WRITE, MAP_SHARED | (there ? MAP_FIXED : 0), fd, map.out.addr_ptr);
    if (at == MAP_FAILED) die("one of many");
    return at;
}
static char *reserve(uint64_t size)
{
    char *at = mmap(0, size, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (at == MAP_FAILED) die("address space");
    return at;
}
static void piece(struct lot *it, char *at, int kind, int of, int page)
{
    it->piece[it->count].at = at; it->piece[it->count].kind = kind; it->piece[it->count].of = of; it->piece[it->count++].page = page;
}
static void must(int done, const char *what) { if (done) die(what); }
static void take_apart(int i)
{
    struct lot *it = &lots[i];
    char *at = whole(it->handle, reserve(4 * P)), *other;
    for (int k = 0; k < 4; k++) *(uint32_t *)(at + k * P) = seed + i * 4 + k;
    switch (i / 2 % 5) {
    case 0: // all of it, and only its end somewhere else
        piece(it, at, WHOLE, i, 0); piece(it, at + 2 * P, WHOLE, i, 2);
        other = whole(it->handle, 0);
        must(munmap(other, 3 * P), "giving a part back");
        piece(it, other + 3 * P, WHOLE, i, 3);
        break;
    case 1: // not its first page, which nobody maps again
        must(munmap(at, P), "giving the first page back");
        for (int k = 1; k < 4; k++) piece(it, at + k * P, WHOLE, i, k);
        break;
    case 2: // other rights in the middle
        must(mprotect(at + P, P, PROT_READ) || mprotect(at + 2 * P, P, PROT_NONE), "rights");
        piece(it, at, WHOLE, i, 0); piece(it, at + P, READ_ONLY, i, 1); piece(it, at + 2 * P, CLOSED, i, 2); piece(it, at + 3 * P, WHOLE, i, 3);
        break;
    case 3: // a page from the middle is moved away, and nobody else gets its place
        other = reserve(P);
        if (mremap(at + P, P, P, MREMAP_MAYMOVE | MREMAP_FIXED, other) == MAP_FAILED) die("moving a page");
        if (mmap(at + P, P, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED, -1, 0) == MAP_FAILED) die("keeping a place");
        piece(it, at, WHOLE, i, 0); piece(it, other, WHOLE, i, 1); piece(it, at + 2 * P, WHOLE, i, 2); piece(it, at + 3 * P, WHOLE, i, 3);
        break;
    default: { // the first page of another buffer in the middle
        union drm_amdgpu_gem_mmap map = { .in = { lots[1].handle } };
        if (call(DRM_IOCTL_AMDGPU_GEM_MMAP, &map)) die("place of another one");
        if (mmap(at + 2 * P, P, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, fd, map.out.addr_ptr) == MAP_FAILED) die("another one in its place");
        piece(it, at, WHOLE, i, 0); piece(it, at + P, WHOLE, i, 1); piece(it, at + 2 * P, WHOLE, 1, 0); piece(it, at + 3 * P, WHOLE, i, 3);
    } }
}
// What this driver must not allow. Another one, or a stand-in that is too kind, would hide a fault.
static void refused(uint32_t handle)
{
    union drm_amdgpu_gem_mmap map = { .in = { handle } };
    if (call(DRM_IOCTL_AMDGPU_GEM_MMAP, &map)) die("place of the first of many");
    struct { uint64_t size, from; int flags; } wrong[] = { { P, P, MAP_SHARED }, { 5 * P, 0, MAP_SHARED }, { 4 * P, 0, MAP_PRIVATE } };
    for (int i = 0; i < 3; i++) if (mmap(0, wrong[i].size, PROT_READ | PROT_WRITE, wrong[i].flags, fd, map.out.addr_ptr + wrong[i].from) != MAP_FAILED || errno != EINVAL) {
        printf("FAILED: the kernel took a mapping that it was thought to refuse (%d)\n", i);
        exit(1);
    }
}
static void make_many(void)
{
    lots = calloc(many + 1, sizeof *lots);
    for (int i = 0; i < many; i++) {
        int seen_too = i % 2;
        lots[i].handle = create(16384, seen_too ? AMDGPU_GEM_DOMAIN_GTT : AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_VM_ALWAYS_VALID |
            (seen_too ? AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED : AMDGPU_GEM_CREATE_NO_CPU_ACCESS));
        va(lots[i].handle, AMDGPU_VA_OP_MAP, R | W, high + 0x400000000ull + i * 65536ull, 0, 16384);
        if (i == 1) refused(lots[1].handle);
        if (seen_too) take_apart(i);
    }
}
static void look_at_many(void)
{
    int line[2], nothing = open("/dev/zero", O_RDONLY | O_CLOEXEC);
    must(nothing < 0 || pipe2(line, O_CLOEXEC | O_NONBLOCK), "a pipe");
    for (int i = 1; i < many; i += 2) for (int k = 0; k < lots[i].count; k++) {
        char *at = lots[i].piece[k].at;
        int kind = lots[i].piece[k].kind;
        // The kernel itself says what may be done there.
        if (kind == CLOSED && (write(line[1], at, 1) >= 0 || errno != EFAULT)) { errno = EIO; die("a closed piece can be read"); }
        if (kind == READ_ONLY && (read(nothing, at + 8, 1) >= 0 || errno != EFAULT)) { errno = EIO; die("a piece to read can be written"); }
        if (kind == CLOSED) must(mprotect(at, P, PROT_READ), "opening a piece");
        if (*(volatile uint32_t *)at != seed + lots[i].piece[k].of * 4 + lots[i].piece[k].page) { errno = EIO; die("one of many buffers"); }
        if (kind == CLOSED) must(mprotect(at, P, PROT_NONE), "closing a piece");
        if (kind == WHOLE) ((volatile uint32_t *)at)[4] = i;
    }
    // And they are the same memory still, not copies of it.
    for (int i = 1; i < many; i += 2) {
        volatile uint32_t *all = (void *)whole(lots[i].handle, 0);
        for (int k = 0; k < lots[i].count; k++) if (lots[i].piece[k].kind == WHOLE && lots[i].piece[k].of == i &&
            // Others have the first page of the first one too, and wrote there after it.
            (i == 1 ? all[lots[i].piece[k].page * P / 4 + 4] < 1 : all[lots[i].piece[k].page * P / 4 + 4] != (uint32_t)i)) { errno = EIO; die("a piece is of something else"); }
        must(munmap((void *)all, 4 * P), "giving it back");
    }
    close(nothing); close(line[0]); close(line[1]);
    if (many) printf("%d more buffers are as they were\n", many);
}
static uint64_t seen_pictures(uint64_t from, const void *content) { return fnv(from, content, STRIPE); }

static void on_card(const char *node)
{
    set_up(node);
    volatile uint64_t *memory = fence.cpu;
    int has_told = 0;
    pthread_t threads[2];
    static double both[2] = { 0.1, 4 };
    for (int i = 0; i < 2 && limits; i++) pthread_create(&threads[i], 0, wait_in_vain, &both[i]);
    static double brief = 50e-6;
    pthread_t more[64], maps[64];
    for (int i = 0; i < shorts; i++) pthread_create(&more[i], 0, wait_in_vain, &brief);
    for (intptr_t i = 0; i < mappers; i++) pthread_create(&maps[i], 0, map_again, (void *)i);
    if (many) make_many();
    if (window) open_window();
    if (!strcmp(shares, "other")) {
        int own = fd;
        if ((fd = open(node, O_RDWR | O_CLOEXEC)) < 0) die(node);
        int file = file_of_sync(syncobj(0)), other = fd;
        fd = own;
        sync_of_file(file);
        close(other); close(file);
    } else if (!strcmp(shares, "sync")) {
        struct drm_syncobj_handle it = { .handle = binary };
        if (call(DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &it)) die("sharing a syncobj");
        close(it.fd);
    } else if (*shares) {
        struct drm_prime_handle it = { .handle = low.handle, .flags = DRM_CLOEXEC | DRM_RDWR };
        if (call(DRM_IOCTL_PRIME_HANDLE_TO_FD, &it)) die("sharing a buffer");
    }
    volatile uint32_t *left = 0;
    if (!strcmp(leaves, "buffer")) {
        struct buffer it = make(P, AMDGPU_GEM_DOMAIN_GTT, AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED, 0, 0);
        left = it.cpu;
        *left = seed;
        close_buffer(it.handle);
    } else if (*leaves) {
        struct buffer it = lend(P, high + 0xc0000000ull, R | W);
        va(it.handle, AMDGPU_VA_OP_UNMAP, R | W, it.va, 0, P);
        must(munmap(it.cpu, P), "giving lent memory back");
    }
    for (uint32_t round = 0; round < rounds; round++) {
        struct buffer *from = round % 2 ? &b : &a, *to = round % 2 ? &a : &b;
        uint32_t bytes = commands(ib.cpu, from->va, to->va, key_of(seed, round));
        uint64_t was = *memory;
        uint64_t number = submit(compute, COMPUTE, AMDGPU_IB_FLAG_EMIT_MEM_SYNC, ib.va, bytes, 0);
        if (was >= number && !has_told++)
            printf("note: the user fence says %llu, and the new work has number %llu\n", (unsigned long long)was, (unsigned long long)number);
        uint32_t stripe = round * STRIPE % (words * 4);
        run_copy(to->va + stripe, staging.va, STRIPE);
        if (how_wait == BY_SYNC && *memory != number) { errno = ERANGE; die("the user fence after the work"); }
        hash = fnv(hash, staging.cpu, STRIPE);
        if (window) {
            struct picture *it = &pictures[round % PICTURES];
            if (desktop >= 0 && lets_go && round >= (uint32_t)lets_go) close_window();
            // Whoever draws waits until the desktop has seen what was there, but not for one that is gone.
            if (desktop >= 0 && it->point && await(it->free_too, it->point, 10)) die("the desktop to be done with a picture");
            draws = it;
            run_copy(staging.va, it->bo.va, STRIPE);
        }
        ((volatile uint32_t *)seen.cpu)[round % (STRIPE / 4)] = round ^ seed;
        if ((round + 1) % every == 0) { printf("round %u %016llx\n", round + 1, (unsigned long long)hash); fflush(stdout); }
        if (pause_ms) usleep(pause_ms * 1000);
    }
    ends = 1;
    for (int i = 0; i < 2 && limits; i++) pthread_join(threads[i], 0);
    for (int i = 0; i < shorts; i++) pthread_join(more[i], 0);
    for (int i = 0; i < mappers; i++) pthread_join(maps[i], 0);
    if (left && *left != seed) { errno = EIO; die("the memory of a closed buffer"); }
    look_at_many();
    if (window) {
        // The desktop says something of its own while it is there.
        if (desktop >= 0) { close_window(); usleep(600000); }
        uint64_t shown = 0xcbf29ce484222325ull;
        for (int i = 0; i < PICTURES; i++) { run_copy(pictures[i].bo.va, staging.va, STRIPE); shown = seen_pictures(shown, staging.cpu); }
        printf("pictures %016llx\n", (unsigned long long)shown);
        look_at_window();
        end_window();
        open_window(); // as after a resume, on what desktop there is then
        end_window();
    }
    struct buffer *last = rounds % 2 ? &b : &a;
    for (uint32_t at = 0; at < words; at += STRIPE / 4) {
        run_copy(last->va + at * 4ull, staging.va, STRIPE);
        hash = fnv(hash, staging.cpu, STRIPE);
    }
    run_copy(low_at, staging.va, STRIPE);
    hash = fnv(hash, staging.cpu, STRIPE);
    for (uint32_t i = 0; i < rounds && i < STRIPE / 4; i++) {
        uint32_t round = i + (rounds - 1 - i) / (STRIPE / 4) * (STRIPE / 4);
        if (((volatile uint32_t *)seen.cpu)[i] != (round ^ seed)) { errno = EIO; die("what the processor wrote"); }
    }
}

static void on_cpu(void)
{
    uint32_t *from = malloc(words * 4ull), *to = malloc(words * 4ull), stripe[STRIPE / 4];
    char *shown = calloc(PICTURES, STRIPE);
    for (uint32_t i = 0; i < words; i++) from[i] = first_word(i, seed);
    for (uint32_t round = 0; round < rounds; round++) {
        uint32_t key = key_of(seed, round);
        #pragma omp parallel for simd
        for (uint32_t i = 0; i < words; i++) {
            uint32_t at = i * 4 % WINDOW;
            uint32_t more = at >= BOUND_AT && at < BOUND_AT + BOUND ? bound_word((at - BOUND_AT) / 4, seed) : 0;
            to[i] = mix_word(from[i] + more, i, key, loops);
        }
        hash = fnv(hash, (char *)to + round * STRIPE % (words * 4), STRIPE);
        memcpy(shown + round % PICTURES * STRIPE, (char *)to + round * STRIPE % (words * 4), STRIPE);
        if ((round + 1) % every == 0) printf("round %u %016llx\n", round + 1, (unsigned long long)hash);
        uint32_t *swap = from; from = to; to = swap;
    }
    uint64_t all = 0xcbf29ce484222325ull;
    for (int i = 0; i < PICTURES; i++) all = seen_pictures(all, shown + i * STRIPE);
    printf("pictures %016llx\n", (unsigned long long)all);
    hash = fnv(hash, from, words * 4ull);
    for (uint32_t i = 0; i < STRIPE / 4; i++) stripe[i] = bound_word(STRIPE / 4 + i, seed);
    hash = fnv(hash, stripe, STRIPE);
}

int main(int count, char **args)
{
    const char *node = "/dev/dri/renderD128";
    const char *desktop_at = 0;
    int cpu = 0, keeps = 0, it;
    static const struct option options[] = { { "cpu", 0, 0, 'c' }, { "node", 1, 0, 'n' }, { "rounds", 1, 0, 'r' },
        { "seed", 1, 0, 's' }, { "mb", 1, 0, 'm' }, { "loops", 1, 0, 'l' }, { "every", 1, 0, 'e' },
        { "wait", 1, 0, 'w' }, { "pause", 1, 0, 'p' }, { "lent", 0, 0, 'L' }, { "limits", 0, 0, 'T' }, { "short", 1, 0, 'H' }, { "maps", 1, 0, 'M' }, { "rest", 1, 0, 'R' }, { "shares", 1, 0, 'S' }, { "leaves", 1, 0, 'V' },
        { "window", 1, 0, 'W' }, { "lets-go", 1, 0, 'G' }, { "desktop", 1, 0, 'D' }, { "keeps", 0, 0, 'K' }, { "many", 1, 0, 'N' }, { "low-at", 1, 0, 'A' }, { "by-copy", 0, 0, 'B' }, { 0 } };
    while ((it = getopt_long(count, args, "", options, 0)) != -1) switch (it) {
        case 'c': cpu = 1; break;
        case 'n': node = optarg; break;
        case 'r': rounds = atoi(optarg); break;
        case 's': seed = atoi(optarg); break;
        case 'm': words = (uint32_t)atoi(optarg) << 18; break;
        case 'l': loops = atoi(optarg); break;
        case 'e': every = atoi(optarg); break;
        case 'p': pause_ms = atoi(optarg); break;
        case 'L': lends = 1; break;
        case 'T': limits = 1; break;
        case 'H': shorts = atoi(optarg); break;
        case 'R': rests = atoi(optarg); break;
        case 'M': mappers = atoi(optarg); break;
        case 'S': shares = optarg; break;
        case 'V': leaves = optarg; break;
        case 'W': window = optarg; break;
        case 'G': lets_go = atoi(optarg); break;
        case 'D': desktop_at = optarg; break;
        case 'K': keeps = 1; break;
        case 'N': many = atoi(optarg); break;
        case 'B': by_copy = 1; break;
        case 'A': low_at = strtoull(optarg, 0, 0); break;
        case 'w': how_wait = !strcmp(optarg, "fence") ? BY_FENCE : !strcmp(optarg, "memory") ? BY_MEMORY : BY_SYNC; break;
        default: return 2;
    }
    if (!words || words > 256u << 18 || !loops || !every || shorts < 0 || shorts > 64 || mappers < 0 || mappers > 64) return 2;
    if (desktop_at) return be_desktop(desktop_at, node, keeps);
    cpu ? on_cpu() : on_card(node);
    printf("final %016llx\n", (unsigned long long)hash);
    return 0;
}
