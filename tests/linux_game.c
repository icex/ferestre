/* For tests/suspend_linux.py: a stand-in for a big game that is a Linux program. It has
 * normal memory in very many mappings, many threads, graphics buffers of all kinds, some of them
 * shared with a stand-in for the desktop, and what else such a game has open. At SIGUSR1 it looks at every
 * byte and says a checksum of all of it.
 *
 *     linux_game SAYS DRIVER MB THREADS MAPPINGS BUFFERS [MODE]
 *     linux_game desktop SOCKET
 *
 * $CARD is the graphics device, $DESKTOP the socket of the stand-in for the desktop. DRIVER is a file
 * that it maps, as a game does its graphics driver. It writes a line to the file SAYS for each check, "BAD ..."
 * for the first thing that is not as it was, and ends then. MODE is something that keeps memory from being moved, or where
 * on the card it has buffers and areas without one. */
#define _GNU_SOURCE
#include <drm/amdgpu_drm.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/timerfd.h>
#include <sys/un.h>
#include <unistd.h>

#define PAGE 4096ul
#define MB (1ul << 20)
#define SHARED 12               /* buffers that the desktop has too: the window's pictures */
#define ADDRESS 0x200000000ull  /* on the card */
#define UPPER 0xffff800100000000ull

static int says = 2, card;
static volatile sig_atomic_t asked;

static void say(const char *how, ...) {
    char line[400];
    va_list all;
    va_start(all, how);
    int size = vsnprintf(line, sizeof line - 1, how, all);
    va_end(all);
    line[size++] = '\n';
    if (write(says, line, size) < 0) _exit(9);
}
#define BAD(...) do { say("BAD " __VA_ARGS__); _exit(1); } while (0)
#define MUST(what) ({ long done_ = (long)(what); if (done_ == -1) BAD("cannot %s: %s", #what, strerror(errno)); done_; })

static uint64_t mix(uint64_t x) {
    x ^= x >> 31; x *= 0x7fb5d329728ea185; x ^= x >> 27; x *= 0x81dadef4bc2dd44d; x ^= x >> 33;
    return x;
}
static void *area(size_t size, int access, int flags, int fd, off_t offset) {
    void *at = mmap(NULL, size, access, flags, fd, offset);
    if (at == MAP_FAILED) BAD("mmap: %s", strerror(errno));
    return at;
}
#define OWN (MAP_PRIVATE | MAP_ANONYMOUS)
#define RW (PROT_READ | PROT_WRITE)

/* Graphics buffers: every third has no place in the program's memory, as most of a game's. What is in those is
 * written and read through one that has, by the card's copy engine. */
struct buffer { uint32_t handle; uint64_t size, va, seed; uint64_t *map; };
static struct buffer *buffers, step, commands;
static int count_buffers;
static uint32_t context;

static struct buffer make(uint64_t size, uint64_t va, int is_seen, uint64_t domain, uint64_t flags) {
    struct buffer b = {.size = size, .va = va};
    union drm_amdgpu_gem_create c = {.in = {size, size >= 65536 ? 65536 : 4096, domain, flags | (is_seen ? 0 : AMDGPU_GEM_CREATE_NO_CPU_ACCESS)}};
    MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_CREATE, &c));
    b.handle = c.out.handle;
    /* In two pieces, the second first, where it is big enough. */
    uint64_t half = size >= 131072 ? size / 2 : 0;
    for (int piece = half ? 0 : 1; piece < 2; piece++) {
        struct drm_amdgpu_gem_va v = {.handle = b.handle, .operation = AMDGPU_VA_OP_MAP, .va_address = va + (piece ? 0 : half),
            .offset_in_bo = piece ? 0 : half, .map_size = piece && half ? half : size - half,
            .flags = AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE | AMDGPU_VM_PAGE_EXECUTABLE};
        MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_VA, &v));
    }
    if (is_seen) {
        union drm_amdgpu_gem_mmap m = {.in = {.handle = b.handle}};
        MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_MMAP, &m));
        b.map = area(size, RW, MAP_SHARED, card, m.out.addr_ptr);
    }
    return b;
}
static void copy_on_card(uint32_t handle, uint64_t from, uint64_t to, uint64_t size) {
    uint32_t copy[] = {1, size - 1, 0, from, from >> 32, to, to >> 32, 0};
    memcpy(commands.map, copy, sizeof copy);
    __sync_synchronize();
    struct drm_amdgpu_bo_list_entry all[] = {{.bo_handle = handle}, {.bo_handle = step.handle}, {.bo_handle = commands.handle}};
    struct drm_amdgpu_bo_list_in list = {~0u, ~0u, 3, sizeof *all, (uintptr_t)all};
    struct drm_amdgpu_cs_chunk_ib ib = {.va_start = commands.va, .ib_bytes = sizeof copy, .ip_type = AMDGPU_HW_IP_DMA};
    struct drm_amdgpu_cs_chunk chunks[] = {{AMDGPU_CHUNK_ID_BO_HANDLES, sizeof list / 4, (uintptr_t)&list},
                                           {AMDGPU_CHUNK_ID_IB, sizeof ib / 4, (uintptr_t)&ib}};
    uint64_t pointers[] = {(uintptr_t)&chunks[0], (uintptr_t)&chunks[1]};
    union drm_amdgpu_cs s = {.in = {.ctx_id = context, .num_chunks = 2, .chunks = (uintptr_t)pointers}};
    while (ioctl(card, DRM_IOCTL_AMDGPU_CS, &s)) if (errno != EINTR) BAD("the card takes no work: %s", strerror(errno));
    union drm_amdgpu_wait_cs w = {.in = {.handle = s.out.handle, .timeout = ~0ull >> 1, .ip_type = AMDGPU_HW_IP_DMA, .ctx_id = context}};
    while (ioctl(card, DRM_IOCTL_AMDGPU_WAIT_CS, &w)) if (errno != EINTR) BAD("the card does not finish: %s", strerror(errno));
    if (w.out.status) BAD("the card does not finish");
}
static void fill_buffer(struct buffer *b) {
    for (uint64_t at = 0; at < b->size; at += step.size) {
        uint64_t some = b->size - at < step.size ? b->size - at : step.size, *to = b->map ? b->map + at / 8 : step.map;
        for (uint64_t i = 0; i < some / 8; i++) to[i] = mix(b->seed + at / 8 + i);
        if (!b->map) copy_on_card(b->handle, step.va, b->va + at, some);
    }
}
static uint64_t check_buffer(int number) {
    struct buffer *b = &buffers[number];
    uint64_t sum = 0;
    static uint64_t *here;
    if (!here) here = malloc(step.size);
    for (uint64_t at = 0; at < b->size; at += step.size) {
        uint64_t some = b->size - at < step.size ? b->size - at : step.size;
        if (!b->map) copy_on_card(b->handle, b->va + at, step.va, some);
        memcpy(here, b->map ? b->map + at / 8 : step.map, some);
        for (uint64_t i = 0; i < some / 8; i++) {
            if (here[i] != mix(b->seed + at / 8 + i)) BAD("graphics buffer %d of %lu KB at %lu", number, b->size >> 10, at + i * 8);
            sum = sum * 31 + here[i];
        }
    }
    return sum;
}

/* The desktop: it gets the window's pictures, and is asked what is in one. */
static int desktop(const char *path) {
    struct sockaddr_un here = {.sun_family = AF_UNIX};
    strcpy(here.sun_path, path);
    int door = socket(AF_UNIX, SOCK_SEQPACKET, 0);
    MUST(bind(door, (void *)&here, sizeof here));
    MUST(listen(door, 1));
    int line = MUST(accept(door, 0, 0)), all[SHARED];
    char byte, room[CMSG_SPACE(sizeof all)];
    struct iovec piece = {&byte, 1};
    struct msghdr message = {.msg_iov = &piece, .msg_iovlen = 1, .msg_control = room, .msg_controllen = sizeof room};
    MUST(recvmsg(line, &message, 0));
    memcpy(all, CMSG_DATA(CMSG_FIRSTHDR(&message)), sizeof all);
    card = MUST(open(getenv("CARD"), O_RDWR));
    uint64_t *map[SHARED];
    for (int i = 0; i < SHARED; i++) {
        struct drm_prime_handle p = {.fd = all[i]};
        MUST(ioctl(card, DRM_IOCTL_PRIME_FD_TO_HANDLE, &p));
        close(all[i]);
        union drm_amdgpu_gem_mmap m = {.in = {.handle = p.handle}};
        MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_MMAP, &m));
        map[i] = area(MB, RW, MAP_SHARED, card, m.out.addr_ptr);
    }
    MUST(send(line, "", 1, 0));
    for (uint32_t which; recv(line, &which, 4, 0) == 4;) MUST(send(line, &map[which][77], 8, 0));
    return 0;
}

static struct buffer pictures[SHARED];
static int to_desktop = -1;
static void share(void) {
    int all[SHARED];
    for (int i = 0; i < SHARED; i++) {
        pictures[i] = make(MB, UPPER + i * 4 * MB, 1, AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED);
        struct drm_prime_handle p = {.handle = pictures[i].handle, .flags = DRM_CLOEXEC | DRM_RDWR};
        MUST(ioctl(card, DRM_IOCTL_PRIME_HANDLE_TO_FD, &p));
        all[i] = p.fd;          /* and stays open here, three times */
        MUST(dup(all[i])), MUST(dup(all[i]));
    }
    struct sockaddr_un there = {.sun_family = AF_UNIX};
    strcpy(there.sun_path, getenv("DESKTOP"));
    to_desktop = MUST(socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0));
    for (int i = 0; connect(to_desktop, (void *)&there, sizeof there); i++) { if (i > 500) BAD("no desktop"); usleep(10000); }
    char byte = 0, room[CMSG_SPACE(sizeof all)] = {0};
    struct iovec piece = {&byte, 1};
    struct msghdr message = {.msg_iov = &piece, .msg_iovlen = 1, .msg_control = room, .msg_controllen = sizeof room};
    struct cmsghdr *it = CMSG_FIRSTHDR(&message);
    *it = (struct cmsghdr){.cmsg_level = SOL_SOCKET, .cmsg_type = SCM_RIGHTS, .cmsg_len = CMSG_LEN(sizeof all)};
    memcpy(CMSG_DATA(it), all, sizeof all);
    MUST(sendmsg(to_desktop, &message, 0));
    MUST(recv(to_desktop, &byte, 1, 0));
}
/* What the game draws, the desktop sees, and in the same buffer. */
static void check_pictures(uint64_t round) {
    for (uint32_t i = 0; i < SHARED; i++) {
        uint64_t seen;
        if (round > 1 && pictures[i].map[77] != mix(round - 1 + i)) BAD("a picture of the window");
        pictures[i].map[77] = mix(round + i);
        MUST(send(to_desktop, &i, 4, 0));
        MUST(recv(to_desktop, &seen, 8, 0));
        if (seen != mix(round + i)) BAD("the desktop does not see what is drawn");
    }
}

/* Mappings of the buffers that were taken apart, each several times. A driver maps a buffer only from its start, so a program
 * has a piece from the middle of one only when it has changed what was around it. All ways to do that are here. */
#define PIECES 74000
#define PIECE 8192ul
enum { WHOLE, READ_ONLY, CLOSED, REPLACED, AWAY };
static struct { uint64_t *at; int buffer, kind; uint64_t offset; } *pieces;
static int count_pieces;
static uint64_t place_of(struct buffer *b) {
    union drm_amdgpu_gem_mmap m = {.in = {.handle = b->handle}};
    MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_MMAP, &m));
    return m.out.addr_ptr;
}
static void take(char *at, int buffer, int kind, uint64_t offset) {
    pieces[count_pieces].at = (void *)at;
    pieces[count_pieces].buffer = buffer, pieces[count_pieces].kind = kind, pieces[count_pieces++].offset = offset;
}
static void map_pieces(int most) {
    /* What a driver of another kind would allow, and this one must not. */
    int first = 0;
    while (!buffers[first].map || buffers[first].size < 4 * PIECE) first++;
    uint64_t place = place_of(&buffers[first]), size = buffers[first].size;
    if (mmap(NULL, PIECE, RW, MAP_SHARED, card, place + PIECE) != MAP_FAILED || errno != EINVAL) BAD("a piece from the middle was mapped");
    if (mmap(NULL, size + PAGE, RW, MAP_SHARED, card, place) != MAP_FAILED || errno != EINVAL) BAD("more than a buffer was mapped");
    if (mmap(NULL, size, RW, MAP_PRIVATE, card, place) != MAP_FAILED || errno != EINVAL) BAD("a copy of a buffer was mapped");
    for (int tries = 0; count_pieces < most; tries++) {
        int which = mix(tries / 4) % count_buffers;      /* each some times */
        struct buffer *b = &buffers[which];
        if (!b->map || b->size < 4 * PIECE) continue;
        uint64_t some = b->size < 32 * PIECE ? b->size : 32 * PIECE;    /* not all of a long one */
        /* In a place of the program's own choosing. */
        char *room = area(some + PIECE, PROT_NONE, OWN | MAP_NORESERVE, -1, 0);
        if (mmap(room, some, RW, MAP_SHARED | MAP_FIXED, card, place_of(b)) == MAP_FAILED) BAD("a buffer: %s", strerror(errno));
        for (uint64_t at = 0; at < some; at += PIECE) {
            int kind = (at / PIECE + tries) % 5;
            if (kind == READ_ONLY) MUST(mprotect(room + at, PIECE, PROT_READ));
            if (kind == CLOSED) MUST(mprotect(room + at, PIECE, PROT_NONE));
            if (kind == REPLACED && mmap(room + at, PIECE, RW, MAP_SHARED | MAP_FIXED, card, place) == MAP_FAILED)
                BAD("another buffer in its place: %s", strerror(errno));
            /* As Wine and Mesa do, so that nobody else gets the address. */
            if (kind == AWAY && mmap(room + at, PIECE, PROT_NONE, OWN | MAP_FIXED | MAP_NORESERVE, -1, 0) == MAP_FAILED) BAD("empty space");
            if (kind == REPLACED) take(room + at, first, kind, 0);
            else if (kind != AWAY) take(room + at, which, kind, at);
        }
        /* And one moved away, from the middle too. */
        if (tries % 64 == 0) {
            char *there = area(PIECE, PROT_NONE, OWN | MAP_NORESERVE, -1, 0);
            for (int i = count_pieces; i-- > 0;) if (pieces[i].buffer == which && pieces[i].kind == WHOLE && pieces[i].offset) {
                if (mremap(pieces[i].at, PIECE, PIECE, MREMAP_MAYMOVE | MREMAP_FIXED, there) == MAP_FAILED) BAD("mremap: %s", strerror(errno));
                pieces[i].at = (void *)there;
                break;
            }
        }
    }
}
/* Every other piece of a buffer, the last first: what is left of a mapping when a piece is taken from it adds up, if whoever maps
 * them again goes by their addresses. */
#define LONG 200
static void map_backwards(void) {
    for (int which = 0; which < count_buffers; which++) if (buffers[which].map && buffers[which].size >= LONG * PIECE) {
        char *from = area(LONG * PIECE, RW, MAP_SHARED, card, place_of(&buffers[which])), *room = area(LONG * PIECE, PROT_NONE, OWN | MAP_NORESERVE, -1, 0);
        for (int i = 0; i < LONG / 2; i++) {
            uint64_t offset = (LONG - 1 - 2 * i) * PIECE;
            if (mremap(from + offset, PIECE, PIECE, MREMAP_MAYMOVE | MREMAP_FIXED, room + 2 * i * PIECE) == MAP_FAILED) BAD("mremap: %s", strerror(errno));
            take(room + 2 * i * PIECE, which, WHOLE, offset);
        }
        MUST(munmap(from, LONG * PIECE));
        return;
    }
    BAD("no buffer is long enough");
}
/* As many mappings as a program may have, but for some. */
static void crowd(int but) {
    check_buffer(1);            /* what it needs itself is there */
    size_t most = 0;
    FILE *limit = fopen("/proc/sys/vm/max_map_count", "r");
    if (!limit || fscanf(limit, "%zu", &most) != 1) BAD("no limit");
    fclose(limit);
    char *all = area((most + 2) * PAGE, PROT_NONE, OWN | MAP_NORESERVE, -1, 0);
    size_t at = 1;
    while (at < most && !mprotect(all + at * PAGE, PAGE, PROT_READ)) at += 2;
    if (at >= most) BAD("no limit was met");
    /* Each that is given back is two fewer, as it joins its neighbours. */
    for (int i = 0; i < but / 2; i++) MUST(mprotect(all + (at -= 2) * PAGE, PAGE, PROT_NONE));
    if (but % 2) MUST(munmap(all, PAGE));
}
/* Each shows the same memory as the buffer's other places, and what is written in one is in all. */
static void check_pieces(uint64_t round) {
    for (int i = 0; i < count_pieces; i++) {
        struct buffer *b = &buffers[pieces[i].buffer];
        uint64_t word = mix(round ^ i) % (PIECE / 8), there = pieces[i].offset / 8 + word, is = mix(b->seed + there);
        int may_write = pieces[i].kind == WHOLE || pieces[i].kind == REPLACED;
        if (pieces[i].kind == CLOSED) MUST(mprotect(pieces[i].at, PIECE, PROT_READ));
        if (pieces[i].at[word] != is) BAD("piece %d of buffer %d", i, pieces[i].buffer);
        *(may_write ? &pieces[i].at[word] : &b->map[there]) = round;
        __sync_synchronize();
        if ((may_write ? b->map[there] : pieces[i].at[word]) != round) BAD("piece %d is of something else than buffer %d", i, pieces[i].buffer);
        b->map[there] = is;
        __sync_synchronize();
        if (pieces[i].kind == CLOSED) MUST(mprotect(pieces[i].at, PIECE, PROT_NONE));
    }
}

/* Where on the card. A game's own driver, or one that lends it the program's addresses, can have buffers anywhere. An area
 * without a buffer (a sparse resource) is in no list, and parts of it have pieces of buffers in their place. */
#define TB (1ull << 40)
#define GB (1ull << 30)
#define MIDDLE 0x400000000000ull
static struct { uint64_t va, size; } areas[40];
static struct { uint64_t va; int buffer; uint64_t offset; } bound[4000];
static int count_areas, count_bound;
static int map_on_card(uint32_t handle, uint32_t how, uint64_t va, uint64_t offset, uint64_t size, uint32_t flags) {
    struct drm_amdgpu_gem_va v = {.handle = handle, .operation = how, .va_address = va, .offset_in_bo = offset, .map_size = size, .flags = flags};
    return ioctl(card, DRM_IOCTL_AMDGPU_GEM_VA, &v);
}
static void more(uint64_t size, uint64_t va) {
    struct buffer *b = &buffers[count_buffers];
    *b = make(size, va, count_buffers % 3 != 0, AMDGPU_GEM_DOMAIN_VRAM, 0);
    b->seed = count_buffers++ * 1000003ull;
    fill_buffer(b);
}
/* One of which nothing tells: whoever asks for a place in it is refused. */
static void hide(uint64_t va, uint64_t size) {
    MUST(map_on_card(0, AMDGPU_VA_OP_MAP, va, 0, size, AMDGPU_VM_PAGE_PRT));
    areas[count_areas].va = va, areas[count_areas++].size = size;
}
static void reserve(uint64_t va, uint64_t size) {
    hide(va, size);
    /* Pieces of buffers in it: at both ends, and in the middle, some twice. */
    uint64_t at[] = {0, size / 2 & ~0xffffull, (size / 2 & ~0xffffull) + 65536, size - 65536};
    for (int i = 0; i < 4; i++) {
        int which = 1 + (count_areas * 4 + i / 2 * 3) % (count_buffers - 1);
        while (buffers[which].size < 131072) which = which % (count_buffers - 1) + 1;
        MUST(map_on_card(buffers[which].handle, AMDGPU_VA_OP_REPLACE, va + at[i], 65536, 65536, AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE));
        bound[count_bound].va = va + at[i], bound[count_bound].buffer = which, bound[count_bound++].offset = 65536;
    }
}
static void settle(const char *mode) {
    if (!strcmp(mode, "places")) {
        /* Buffers where a copy of an older Ferestre went, and far from each other. */
        for (int i = 0; i < 12; i++) more((i % 4 + 1) * 40960, MIDDLE - 160 * MB + i * 48 * MB);
        for (int i = 1; i < 8; i++) more(MB, i * 16 * TB - 512 * MB), more(MB, 0xffff800000000000ull + i * 16 * TB + 512 * MB);
        more(65536, 0x7ffffff00000ull);
        more(65536, 0x800000000ull);
    }
    if (!strcmp(mode, "places") || !strcmp(mode, "sparse")) {
        /* The middle of each half and each quarter, where there is most room. */
        for (int i = 1; i < 8; i++) if (strcmp(mode, "places")) reserve(i * 16 * TB - 32 * GB, 64 * GB), reserve(0xffff800000000000ull + i * 16 * TB - 32 * GB, 64 * GB);
        for (int i = 0; i < 8 && !strcmp(mode, "places"); i++) reserve(i * 16 * TB + 8 * TB - 32 * GB, 64 * GB);
        /* And the middle of what is left between those. */
        for (int i = 0; i < 8 && strcmp(mode, "places"); i++) hide(i * 16 * TB + 8 * TB - 32 * GB, 64 * GB), hide(0xffff800000000000ull + i * 16 * TB + 8 * TB - 32 * GB, 64 * GB);
        /* One small buffer in place of all that has none, again and again. */
        for (int i = 0; i < 2000; i++) {
            bound[count_bound].va = 0xffffc10000000000ull + i * 65536ull, bound[count_bound].buffer = 0, bound[count_bound++].offset = 0;
            MUST(map_on_card(buffers[0].handle, AMDGPU_VA_OP_MAP, bound[count_bound - 1].va, 0, 65536, AMDGPU_VM_PAGE_READABLE));
        }
    }
    if (!strcmp(mode, "no-room") || !strcmp(mode, "little-room")) {
        int some = !strcmp(mode, "little-room");
        /* Everything, but for what the buffers need, and one gap in the upper half that nothing tells of. */
        reserve(0x10000, ADDRESS - 0x10000);
        reserve(0x800000000ull, 0x800000000000ull - 0x800000000ull);
        reserve(0xffff800000000000ull, 4 * GB);
        reserve(0xffff800900000000ull, 0xffffd30000000000ull - 0xffff800900000000ull);
        uint64_t next = 0xffffd30000000000ull + (some ? 2 * TB : 0);
        reserve(next, 0xffffffffff000000ull - next);
        for (uint64_t va = ADDRESS + 8 * MB; !some && va < 0x800000000ull; va += 32 * MB) map_on_card(0, AMDGPU_VA_OP_MAP, va, 0, 16 * MB, AMDGPU_VM_PAGE_PRT);
        for (uint64_t va = UPPER + 48 * MB; !some && va < 0xffff800900000000ull; va += 32 * MB) map_on_card(0, AMDGPU_VA_OP_MAP, va + 8 * MB, 0, 24 * MB, AMDGPU_VM_PAGE_PRT);
    }
}
/* Whether each area is still there, with what was put in it and nothing else. */
static void check_areas(void) {
    for (int i = 0; i < count_bound; i++) {
        struct buffer *b = &buffers[bound[i].buffer];
        if (count_bound > 1000 && i % 37 && i > 100) continue;
        copy_on_card(b->handle, bound[i].va, step.va, 65536);
        for (uint64_t j = 0; j < 8192; j++) if (step.map[j] != mix(b->seed + bound[i].offset / 8 + j)) BAD("piece %d of a sparse area", i);
    }
    for (int i = 0; i < count_areas; i++) {
        uint64_t size = areas[i].size, at[] = {65536, size / 4 & ~0xffffull, (size / 2 & ~0xffffull) - 65536, (size / 4 & ~0xffffull) * 3, size - 131072};
        for (int j = 0; j < 5; j++) {
            memset(step.map, 1, 65536);
            copy_on_card(step.handle, areas[i].va + at[j], step.va, 65536);
            for (int k = 0; k < 8192; k++) if (step.map[k]) BAD("sparse area %d is not empty", i);
            /* The real driver writes a line to the kernel's log for each. */
            if (getenv("LD_PRELOAD") && (!map_on_card(step.handle, AMDGPU_VA_OP_MAP, areas[i].va + at[j], 0, 65536, AMDGPU_VM_PAGE_READABLE) || errno != EINVAL))
                BAD("sparse area %d has gone", i);
        }
    }
}

/* Threads as in a game: some work, some wait for each other in every way there is. */
static int events[9], pipes[2], epoll, timer, threads;
static _Atomic uint64_t done_by[1000];
static _Atomic uint32_t bell;
static void *works(void *arg) {
    size_t me = (size_t)arg, words = 8192;
    uint64_t *heap = malloc(words * 8), stack[1024], count = 1;
    for (size_t i = 0; i < words; i++) heap[i] = mix(me + i) + count;
    for (size_t i = 0; i < 1024; i++) stack[i] = mix(me ^ i) + count;
    for (;; count++) {
        for (size_t i = 0; i < words; i++) if (heap[i]++ != mix(me + i) + count) BAD("heap of thread %zu", me);
        for (size_t i = 0; i < 1024; i++) if (stack[i]++ != mix(me ^ i) + count) BAD("stack of thread %zu", me);
        atomic_fetch_add(&done_by[me], 1);
        uint64_t value;
        struct epoll_event event;
        switch (me % 6) {
        case 0: usleep(me * 37 % 3000); break;
        case 1: { uint32_t now = atomic_load(&bell); syscall(SYS_futex, &bell, 128, now, NULL, NULL, 0); break; }
        case 2: if (read(events[me % 9], &value, 8) != 8 && errno != EINTR) BAD("an event: %s", strerror(errno)); break;
        case 3: if (epoll_wait(epoll, &event, 1, 50) < 0 && errno != EINTR) BAD("epoll: %s", strerror(errno)); break;
        case 4: if (read(pipes[0], &value, 1) < 0 && errno != EINTR) BAD("a pipe: %s", strerror(errno)); break;
        case 5: if (me > 24) usleep(500); break;   /* a few never wait */
        }
    }
    return NULL;
}
static void *rings(void *arg) {
    for (uint64_t one = 1;; usleep(2000)) {
        atomic_fetch_add(&bell, 1);
        syscall(SYS_futex, &bell, 129, 1000, NULL, NULL, 0);
        for (int i = 0; i < 9; i++) if (write(events[i], &one, 8) < 0 && errno != EAGAIN) BAD("an event cannot be given");
        for (int i = 0; i < 30; i++) if (write(pipes[1], "", 1) < 0 && errno != EAGAIN) BAD("a pipe is full");
    }
    return arg;
}

static void was_asked(int signal) { (void)signal; asked = 1; }

/* What keeps memory from being moved, or part of it. */
static void begin(const char *mode, void *lent) {
    #define IS(name) (!strcmp(mode, name))
    char ring[120] = {0};
    if (IS("ring")) MUST(syscall(SYS_io_uring_setup, 8, ring));
    if (IS("hidden-ring")) {    /* in memory of the program's own, and with no descriptor */
        uint64_t *places = (void *)(ring + 40);
        places[4] = (uintptr_t)area(PAGE, RW, OWN | MAP_POPULATE, -1, 0);
        places[9] = (uintptr_t)area(PAGE, RW, OWN | MAP_POPULATE, -1, 0);
        *(uint32_t *)(ring + 8) = 1 << 14 | 1 << 15;
        MUST(syscall(SYS_io_uring_setup, 8, ring));
    }
    if (!strncmp(mode, "crowded-", 8)) crowd(atoi(mode + 8));
    if (IS("no-new-code")) MUST(prctl(65, 1, 0, 0, 0));
    if (IS("filter")) {
        /* One that ends whoever makes code. */
        /* The C library does the same call for the first memory of each thread. */
        for (int i = 0; i < threads; i++) while (!done_by[i]) usleep(1000);
        struct sock_filter what[] = {BPF_STMT(BPF_LD | BPF_W | BPF_ABS, 0), BPF_JUMP(BPF_JMP | BPF_JEQ, SYS_mprotect, 0, 1),
                                     BPF_STMT(BPF_RET, SECCOMP_RET_KILL_PROCESS), BPF_STMT(BPF_RET, SECCOMP_RET_ALLOW)};
        struct sock_fprog all = {4, what};
        MUST(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0));
        MUST(syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &all));
    }
    if (IS("lent")) {
        struct drm_amdgpu_gem_userptr u = {.addr = (uintptr_t)lent, .size = MB,
            .flags = AMDGPU_GEM_USERPTR_ANONONLY | AMDGPU_GEM_USERPTR_VALIDATE | AMDGPU_GEM_USERPTR_REGISTER};
        MUST(ioctl(card, DRM_IOCTL_AMDGPU_GEM_USERPTR, &u));
    }
    if (IS("not-in-children")) MUST(madvise(buffers[1].map, buffers[1].size, MADV_DONTFORK));
    if (IS("unknown")) {        /* something of the kernel's that nobody has looked at */
        uint64_t access = 1;
        MUST(syscall(SYS_landlock_create_ruleset, &access, 8, 0));
    }
}

int main(int count, char **args) {
    if (count == 3 && !strcmp(args[1], "desktop")) return desktop(args[2]);
    if (count < 7) return 2;
    says = MUST(open(args[1], O_WRONLY | O_APPEND));
    size_t size = strtoul(args[3], NULL, 0) * MB, mappings = atoi(args[5]);
    threads = atoi(args[4]);
    count_buffers = atoi(args[6]);
    const char *mode = count > 7 ? args[7] : "";
    signal(SIGUSR1, was_asked);
    int driver = MUST(open(args[2], O_RDONLY));
    area(PAGE, PROT_READ | PROT_EXEC, MAP_PRIVATE, driver, 0);
    close(driver);

    uint64_t *plain = area(size, RW, OWN, -1, 0);
    for (size_t i = 0; i < size / 8; i++) plain[i] = mix(i);
    /* Two for each: a page that is used, and one that nobody may touch. */
    uint64_t *small = area(mappings * PAGE, RW, OWN | MAP_NORESERVE, -1, 0);
    for (size_t i = 0; i < mappings; i += 2) {
        for (size_t j = 0; j < 512; j++) small[i * 512 + j] = mix(i ^ j << 20);
        MUST(mprotect(small + (i + 1) * 512, PAGE, PROT_NONE));
    }

    if (count_buffers) {
        /* As one that looks at each card to choose one, and keeps it open. */
        if (!strcmp(mode, "looked")) MUST(open("/dev/dri/card0", O_RDWR | O_CLOEXEC));
        card = MUST(open(getenv("CARD"), O_RDWR | O_CLOEXEC));
        union drm_amdgpu_ctx c = {.in = {.op = AMDGPU_CTX_OP_ALLOC_CTX}};
        MUST(ioctl(card, DRM_IOCTL_AMDGPU_CTX, &c));
        context = c.out.alloc.ctx_id;
        commands = make(PAGE, ADDRESS, 1, AMDGPU_GEM_DOMAIN_GTT, 0);
        step = make(2 * MB, ADDRESS + 4 * MB, 1, AMDGPU_GEM_DOMAIN_GTT, 0);
        int all = count_buffers;
        buffers = calloc(all + 64, sizeof *buffers);
        for (int i = 0; i < all; i++) {
            uint64_t bytes = i % 40 == 0 && i < 1000 ? 16 * MB : i % 3 ? PAGE << i % 7 : 65536 + PAGE;
            uint64_t domain = i % 4 == 3 ? AMDGPU_GEM_DOMAIN_GTT : i % 4 == 2 ? AMDGPU_GEM_DOMAIN_GTT | AMDGPU_GEM_DOMAIN_VRAM : AMDGPU_GEM_DOMAIN_VRAM;
            buffers[i] = make(bytes, (i % 2 ? UPPER + 256 * MB : ADDRESS + 64 * MB) + i * 32 * MB, i % 3 != 0, domain,
                              i % 5 ? 0 : AMDGPU_GEM_CREATE_VM_ALWAYS_VALID);
            buffers[i].seed = i * 1000003ull;
            count_buffers = i + 1;
            fill_buffer(&buffers[i]);
        }
        settle(mode);
        pieces = calloc(PIECES + 256, sizeof *pieces);
        /* First, as what is mapped later mostly gets a lower address: so they come last. */
        if (!strncmp(mode, "crowded", 7)) map_backwards();
        if (!strcmp(mode, "pieces")) map_pieces(PIECES);
        if (!strcmp(mode, "some-pieces") || !strncmp(mode, "crowded", 7)) map_pieces(90);
        share();
        struct drm_syncobj_create s = {0};
        for (int i = 0; i < 12 && !ioctl(card, DRM_IOCTL_SYNCOBJ_CREATE, &s); i++) {
            struct drm_syncobj_handle h = {.handle = s.handle};
            MUST(ioctl(card, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &h));
        }
    }
    for (int i = 0; i < 9; i++) events[i] = MUST(eventfd(0, 0));
    for (int i = 0; i < 9; i++) MUST(fcntl(events[i], F_SETFL, 0));
    MUST(pipe(pipes));
    MUST(fcntl(pipes[1], F_SETFL, O_NONBLOCK));
    epoll = MUST(epoll_create1(0));
    timer = MUST(timerfd_create(CLOCK_MONOTONIC, 0));
    struct itimerspec every = {{0, 7000000}, {0, 7000000}};
    MUST(timerfd_settime(timer, 0, &every, NULL));
    struct epoll_event event = {.events = EPOLLIN | EPOLLET};
    MUST(epoll_ctl(epoll, EPOLL_CTL_ADD, timer, &event));
    pthread_attr_t attributes;
    pthread_attr_init(&attributes);
    pthread_attr_setstacksize(&attributes, 128 << 10);
    pthread_t it;
    if (threads && pthread_create(&it, &attributes, rings, NULL)) BAD("a thread");
    for (size_t i = 0; i < (size_t)threads; i++) if (pthread_create(&it, &attributes, works, (void *)i)) BAD("a thread");
    begin(mode, plain);
    say("ready");

    for (uint64_t checks = 1;; checks++) {
        while (!asked) usleep(1000);
        asked = 0;
        uint64_t normal = 0, graphics = 0, had[1000];
        for (size_t i = 0; i < size / 8; i++) {
            if (plain[i] != mix(i)) BAD("normal memory at %zu", i);
            normal = normal * 31 + plain[i];
        }
        for (size_t i = 0; i < mappings; i += 2) for (size_t j = 0; j < 512; j++) {
            if (small[i * 512 + j] != mix(i ^ j << 20)) BAD("small mapping %zu", i);
            normal = normal * 31 + small[i * 512 + j];
        }
        for (int i = 0; i < count_buffers; i++) graphics = graphics * 31 + check_buffer(i);
        if (count_pieces) check_pieces(checks);
        check_areas();
        if (count_buffers) check_pictures(checks);
        for (int i = 0; i < threads; i++) had[i] = done_by[i];
        for (int i = 0, tries = 0; i < threads; i++) while (done_by[i] == had[i]) {
            if (tries++ > 30000) BAD("thread %d stands still", i);
            usleep(1000);
        }
        say("ok %lu %016lx %016lx", checks, normal, graphics);
    }
}
