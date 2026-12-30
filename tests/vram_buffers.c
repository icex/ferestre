// A stand-in for a game, for tests/suspend_vram.py. It has some hundred graphics buffers, writes to
// them all the time, and looks whether anything in them, or about them, has changed that should not.
//
//   vram_buffers MODE [SECONDS]
//
// "ready" once it runs. At SIGTERM it looks at everything once more, says "ok", and ends with 0.
//   plain       one process, with free numbers between those of its buffers
//   gap         a thread asks where to map a buffer, and only does it SECONDS later, again and again
//   again       the same with a buffer that is mapped already
//   processes   a second process with a device and buffers of its own
//   fork        a second process with the same open device and the same buffers mapped
//   leftover    the same, but it has closed the device
//   outside     the second process of "fork" is in the control group $OUTSIDE
//   exported    a second process has imported some of the buffers
//   doorbell    a buffer as user queues need it (it makes no queue)
//   children    a thread that starts one child after the other, which end within 4 ms
//   compat      the main thread runs 32-bit code, as the threads of a 32-bit game in a 64-bit Wine
//   asks        a thread that knows where to map a buffer, but only asks for that again, for ever
//   stuck       a thread that cannot be stopped for SECONDS: it waits for a vfork
//   works       SECONDS megabytes that may be on the card or not, as Mesa's Vulkan has them, and work for the card
//               that does nothing, again and again. At SIGUSR1 it closes the card, and goes on without
//   busy        the same, with more work than the card can do: some is always waiting, as in a game that is slowed
//               down by the card. This and "changes" also have 64 MB of normal memory, and look at it at the end
//   changes     two threads that make a buffer and let go of it, again and again, as a game that loads things
//   fill        no game: takes all the graphics memory of the card but SECONDS megabytes
//
// $BUFFERS is how many buffers there are, 300 without it. Those after that are small.
#define _GNU_SOURCE
#include <drm/amdgpu_drm.h>
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define FAIL(...) do { fprintf(stderr, __VA_ARGS__); fprintf(stderr, " (%s)\n", strerror(errno)); _exit(1); } while (0)
#define MOST 5000
#define COUNT count
#define ADDRESS 0x200000000ull      // on the GPU

struct buffer { uint32_t handle; uint64_t size, va; volatile uint32_t *map; uint32_t round; };
static struct buffer buffers[MOST];
static int count = 300;
static int card;
static uint32_t loose;              // a buffer that nobody has mapped
static double seconds;
static volatile sig_atomic_t ending, closing;
static volatile uint32_t *flags;    // in low memory: a counter, and an end, for the 32-bit code

static void end(int signal) { (void)signal; ending = 1; }
static void end_card(int signal) { (void)signal; closing = 1; }
static double now(void) {
    struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static void nap(double s) {
    struct timespec t = {(time_t)s, (long)((s - (time_t)s) * 1e9)};
    while (nanosleep(&t, &t) && errno == EINTR && !ending) {}
}
static int open_card(void) {
    glob_t g;
    if (glob("/dev/dri/renderD*", 0, 0, &g)) FAIL("no render node");
    for (size_t i = 0; i < g.gl_pathc; i++) {
        int fd = open(g.gl_pathv[i], O_RDWR | O_CLOEXEC);
        char name[16] = "";
        struct drm_version v = {.name_len = 15, .name = name};
        if (fd >= 0 && !ioctl(fd, DRM_IOCTL_VERSION, &v) && !strcmp(name, "amdgpu")) return fd;
        if (fd >= 0) close(fd);
    }
    FAIL("no AMD card");
}
static uint32_t create(uint64_t size, uint64_t domain, uint64_t flag) {
    union drm_amdgpu_gem_create c = {.in = {size, 4096, domain, flag}};
    if (ioctl(card, DRM_IOCTL_AMDGPU_GEM_CREATE, &c)) FAIL("create %lu", size);
    return c.out.handle;
}
static void discard(uint32_t handle) {
    struct drm_gem_close c = {.handle = handle};
    if (ioctl(card, DRM_IOCTL_GEM_CLOSE, &c)) FAIL("close %u", handle);
}
static uint64_t place(uint32_t handle) {
    union drm_amdgpu_gem_mmap m = {.in = {.handle = handle}};
    if (ioctl(card, DRM_IOCTL_AMDGPU_GEM_MMAP, &m)) FAIL("place of %u", handle);
    return m.out.addr_ptr;
}
static uint32_t *map(uint64_t size, uint64_t offset) {
    uint32_t *p = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, card, offset);
    if (p == MAP_FAILED) FAIL("mmap %#lx", offset);
    return p;
}
static uint32_t value(int which, uint64_t at, uint32_t round) { return (which * 7919u + (uint32_t)at) * 2654435761u + round; }
// Every 256th word is enough: each page has four.
static void fill(int i) {
    for (uint64_t at = 0; at < buffers[i].size / 4; at += 256) buffers[i].map[at] = value(i, at, buffers[i].round);
}
static void check(int i) {
    for (uint64_t at = 0; at < buffers[i].size / 4; at += 256)
        if (buffers[i].map[at] != value(i, at, buffers[i].round)) FAIL("buffer %d has changed at %lu", i, at);
}
static void make_buffers(void) {
    uint32_t spare[MOST];
    card = open_card();
    for (int i = 0; i < COUNT; i++) {
        struct buffer *b = &buffers[i];
        spare[i] = create(4096, AMDGPU_GEM_DOMAIN_GTT, 0);
        b->size = i >= 300 ? 4096 : i % 50 == 0 ? 40ull << 20 : i % 3 ? 4096ull << i % 8 : 65536 + 4096;
        b->handle = create(b->size, i % 4 ? AMDGPU_GEM_DOMAIN_VRAM : AMDGPU_GEM_DOMAIN_GTT,
                           (i % 4 ? AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED : 0) | (i % 5 ? 0 : AMDGPU_GEM_CREATE_VM_ALWAYS_VALID));
        b->va = ADDRESS + (i < 300 ? i * (64ull << 20) : (300ull << 26) + i * 4096ull);
        struct drm_amdgpu_gem_va v = {.handle = b->handle, .operation = AMDGPU_VA_OP_MAP, .va_address = b->va, .map_size = b->size,
                                      .flags = AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE};
        if (ioctl(card, DRM_IOCTL_AMDGPU_GEM_VA, &v)) FAIL("GPU address");
        b->map = map(b->size, place(b->handle));
        fill(i);
    }
    for (int i = 0; i < COUNT; i++) if (i % 3) discard(spare[i]);
    loose = create(1 << 20, AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED);
    uint32_t *p = map(1 << 20, place(loose));
    for (int i = 0; i < 1 << 18; i++) p[i] = i ^ 0x5a5a5a5a;
    munmap(p, 1 << 20);
}
// Until the end: write something new to one buffer after the other, and look at the next.
static void run(void) {
    long loops = 0;
    for (; !ending; loops++) {
        int i = loops % COUNT;
        check(i); buffers[i].round++; fill(i);
        if (i % 20 == 0) nap(0.001);
    }
    for (int i = 0; i < COUNT; i++) check(i);
    if (loops < 10) FAIL("only %ld loops", loops);
}
static void fill_card(double leave) {
    card = open_card();
    for (;;) {
        struct drm_amdgpu_memory_info m;
        struct drm_amdgpu_info i = {.return_pointer = (uintptr_t)&m, .return_size = sizeof m, .query = AMDGPU_INFO_MEMORY};
        if (ioctl(card, DRM_IOCTL_AMDGPU_INFO, &i)) FAIL("memory info");
        if (m.vram.heap_usage + (uint64_t)(leave * 1048576) + (64 << 20) > m.vram.total_heap_size) break;
        create(64 << 20, AMDGPU_GEM_DOMAIN_VRAM, 0);
    }
    puts("ready"); fflush(stdout);
    while (!ending) nap(0.1);
    puts("ok");
}
// Give the card what is at `va`, to be done after number `after` on the other kind of engine. Returns its number.
static uint64_t give_work(uint32_t context, uint32_t work, int engine, uint64_t va, uint32_t bytes, int other, uint64_t after) {
    struct drm_amdgpu_bo_list_entry entry = {.bo_handle = work};
    struct drm_amdgpu_bo_list_in list = {~0u, ~0u, 1, sizeof entry, (uintptr_t)&entry};
    struct drm_amdgpu_cs_chunk_ib ib = {.va_start = va, .ib_bytes = bytes, .ip_type = engine};
    struct drm_amdgpu_cs_chunk_dep first = {.ip_type = other, .ctx_id = context, .handle = after};
    struct drm_amdgpu_cs_chunk chunks[] = {{AMDGPU_CHUNK_ID_BO_HANDLES, sizeof list / 4, (uintptr_t)&list},
                                           {AMDGPU_CHUNK_ID_IB, sizeof ib / 4, (uintptr_t)&ib},
                                           {AMDGPU_CHUNK_ID_DEPENDENCIES, sizeof first / 4, (uintptr_t)&first}};
    uint64_t pointers[] = {(uintptr_t)&chunks[0], (uintptr_t)&chunks[1], (uintptr_t)&chunks[2]};
    union drm_amdgpu_cs s;
    do {
        s = (union drm_amdgpu_cs){.in = {.ctx_id = context, .num_chunks = after ? 3 : 2, .chunks = (uintptr_t)pointers}};
    } while (ioctl(card, DRM_IOCTL_AMDGPU_CS, &s) && errno == EINTR);
    if (!s.out.handle) FAIL("work for the card");
    return s.out.handle;
}
// Copies of some 10 ms, each after an empty piece of work on another engine that waits for the copy before it. So
// neither engine ever has all that it was given.
static void keep_card_busy(uint32_t context, uint32_t work) {
    enum { COPIES = 16, AHEAD = 8 };
    uint32_t *code = map(4096, place(work));
    for (int i = 0; i < COPIES; i++) {
        uint64_t from = ADDRESS + (16 << 20), to = from + (16 << 20);
        uint32_t copy[] = {1, (16 << 20) - 1, 0, (uint32_t)from, from >> 32, (uint32_t)to, to >> 32};
        memcpy(code + i * 7, copy, sizeof copy);
    }
    for (int i = 0; i < 8; i++) code[512 + i] = 0xffff1000;     // nothing, for the compute engine
    uint64_t copies[AHEAD] = {0}, empty = 0;
    for (long n = 0; !ending; n++) {
        if (copies[n % AHEAD]) {
            union drm_amdgpu_wait_cs w;
            do {
                w = (union drm_amdgpu_wait_cs){.in = {.handle = copies[n % AHEAD], .timeout = ~0ull >> 1,
                                                      .ip_type = AMDGPU_HW_IP_DMA, .ctx_id = context}};
            } while (ioctl(card, DRM_IOCTL_AMDGPU_WAIT_CS, &w) && errno == EINTR);
        }
        copies[n % AHEAD] = give_work(context, work, AMDGPU_HW_IP_DMA, ADDRESS, COPIES * 28, AMDGPU_HW_IP_COMPUTE, empty);
        empty = give_work(context, work, AMDGPU_HW_IP_COMPUTE, ADDRESS + 2048, 32, AMDGPU_HW_IP_DMA, copies[n % AHEAD]);
    }
}
// Normal memory of the program's own, which goes to the disk too.
enum { NORMAL = 64 << 17 };
static uint64_t *normal;
static void make_normal(void) {
    normal = malloc(NORMAL * 8);
    if (!normal) FAIL("no memory");
    for (uint64_t i = 0; i < NORMAL; i++) normal[i] = i * 0x9e3779b97f4a7c15ull + 1;
}
static void check_normal(void) {
    for (uint64_t i = 0; i < NORMAL; i++) if (normal[i] != i * 0x9e3779b97f4a7c15ull + 1) FAIL("normal memory has changed at %lu", i);
}
static void make_card_work(double megabytes, bool busy) {
    card = open_card();
    uint32_t work = create(4096, AMDGPU_GEM_DOMAIN_GTT, 0);
    struct drm_amdgpu_gem_va v = {.handle = work, .operation = AMDGPU_VA_OP_MAP, .va_address = ADDRESS, .map_size = 4096,
                                  .flags = AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_EXECUTABLE};
    if (ioctl(card, DRM_IOCTL_AMDGPU_GEM_VA, &v)) FAIL("GPU address");
    for (int i = 0; i < megabytes / 16; i++) {
        v.handle = create(16 << 20, AMDGPU_GEM_DOMAIN_VRAM | AMDGPU_GEM_DOMAIN_GTT,
                          AMDGPU_GEM_CREATE_NO_CPU_ACCESS | AMDGPU_GEM_CREATE_VM_ALWAYS_VALID);
        v.va_address += 16 << 20, v.map_size = 16 << 20;
        v.flags |= AMDGPU_VM_PAGE_WRITEABLE;
        if (ioctl(card, DRM_IOCTL_AMDGPU_GEM_VA, &v)) FAIL("GPU address");
    }
    union drm_amdgpu_ctx c = {.in = {.op = AMDGPU_CTX_OP_ALLOC_CTX}};
    if (ioctl(card, DRM_IOCTL_AMDGPU_CTX, &c)) FAIL("context");
    uint32_t context = c.out.alloc.ctx_id;
    puts("ready"); fflush(stdout);
    if (busy) keep_card_busy(context, work);
    while (!ending) {
        struct drm_amdgpu_bo_list_entry entry = {.bo_handle = work};
        struct drm_amdgpu_bo_list_in list = {~0u, ~0u, 1, sizeof entry, (uintptr_t)&entry};
        struct drm_amdgpu_cs_chunk_ib ib = {.va_start = ADDRESS, .ib_bytes = 32, .ip_type = AMDGPU_HW_IP_DMA};
        struct drm_amdgpu_cs_chunk chunks[] = {{AMDGPU_CHUNK_ID_BO_HANDLES, sizeof list / 4, (uintptr_t)&list},
                                               {AMDGPU_CHUNK_ID_IB, sizeof ib / 4, (uintptr_t)&ib}};
        uint64_t pointers[] = {(uintptr_t)&chunks[0], (uintptr_t)&chunks[1]};
        union drm_amdgpu_cs s = {.in = {.ctx_id = context, .num_chunks = 2, .chunks = (uintptr_t)pointers}};
        if (ioctl(card, DRM_IOCTL_AMDGPU_CS, &s) && errno != EINTR) FAIL("work for the card");
        nap(0.005);
        if (closing) { close(card); while (!ending) nap(0.05); }
    }
    if (busy) check_normal();
    puts("ok");
}
static void *changes(void *a) {
    while (!ending) discard(create(4096, AMDGPU_GEM_DOMAIN_GTT, 0));
    return a;
}
static void *run_thread(void *a) { run(); return a; }

static void *gap(void *a) {
    while (!ending) {
        uint64_t offset = place(loose);
        for (double t = now(); now() < t + seconds;) {}
        uint32_t *p = map(1 << 20, offset);
        for (int i = 0; i < 1 << 18; i += 99) if (p[i] != (i ^ 0x5a5a5a5au)) FAIL("another buffer was mapped");
        munmap(p, 1 << 20);
        nap(0.1);
    }
    return a;
}
static void *asks(void *a) {
    union drm_amdgpu_gem_mmap m;
    register uint64_t offset __asm__("r12") = place(loose);
    while (!ending) { __asm__ volatile("" : "+r"(offset)); m.in.handle = loose; syscall(SYS_ioctl, card, DRM_IOCTL_AMDGPU_GEM_MMAP, &m); }
    return a;
}
static void *children(void *a) {
    while (!ending) {
        pid_t child = fork();
        if (!child) { nap(0.001 * (rand() % 5)); _exit(0); }
        rand();
        waitpid(child, 0, 0);
    }
    return a;
}
static void *stuck(void *a) {
    if (!vfork()) { struct timespec t = {(time_t)seconds, 0}; nanosleep(&t, 0); _exit(0); }
    return a;
}
static void compat(void) {
    static const unsigned char code[] = {
        0xff, 0x01,                         // 32-bit: incl (%ecx)
        0x83, 0x3a, 0x00, 0x74, 0xf9,       // while !(%edx)
        0xea, 0, 0, 0, 0, 0x33, 0x00,       // to 64-bit code: ljmp $0x33, ...
        0x41, 0xff, 0xe0};                  // here: jmp *%r8
    unsigned char *low = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS | MAP_32BIT, -1, 0);
    if (low == MAP_FAILED) FAIL("no low memory");
    memcpy(low, code, sizeof code);
    *(uint32_t *)(low + 8) = (uint32_t)(uintptr_t)low + 14;
    __asm__ volatile("mov $0x2b, %%eax; mov %%eax, %%ds; mov %%rsp, %%r9; sub $128, %%rsp; lea 1f(%%rip), %%r8;"
                     "pushq $0x23; pushq %0; lretq; 1: mov %%r9, %%rsp"
                     : : "b"((uint64_t)low), "c"(&flags[0]), "d"(&flags[1]) : "rax", "r8", "r9", "memory", "cc");
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    const char *mode = argv[1];
    #define IS(name) (!strcmp(mode, name))
    seconds = argc > 2 ? atof(argv[2]) : 1;
    if (getenv("BUFFERS")) count = atoi(getenv("BUFFERS"));
    if (count < 10 || count > MOST) return 2;
    signal(SIGTERM, end);
    if (IS("fill")) { fill_card(seconds); return 0; }
    signal(SIGUSR1, end_card);
    if (IS("busy") || IS("changes")) make_normal();
    if (IS("works") || IS("busy")) { make_card_work(seconds, IS("busy")); return 0; }
    pid_t child = 0;
    pthread_t thread;
    if (IS("processes")) child = fork();
    make_buffers();
    if (IS("fork") || IS("leftover") || IS("outside")) {
        // The two take turns, by halves of the buffers, so that each sees only its own changes.
        if (!(child = fork())) {
            prctl(PR_SET_PDEATHSIG, SIGKILL);
            FILE *f = IS("outside") ? fopen(getenv("OUTSIDE"), "w") : 0;
            if (f) { fprintf(f, "0"); fclose(f); }
            if (IS("leftover")) close(card);
            while (!ending) { for (int i = 1; i < COUNT; i += 2) { check(i); } nap(0.01); }
            return 0;
        }
        puts("ready"); fflush(stdout);
        for (long n = 0; !ending; n++) { int i = n * 2 % COUNT; check(i); buffers[i].round++; fill(i); if (!(n % 20)) nap(0.001); }
        for (int i = 0; i < COUNT; i++) check(i);
    } else if (IS("exported")) {
        int fds[3];
        for (int i = 0; i < 3; i++) {
            struct drm_prime_handle p = {.handle = buffers[i + 1].handle, .flags = DRM_CLOEXEC | DRM_RDWR};
            if (ioctl(card, DRM_IOCTL_PRIME_HANDLE_TO_FD, &p)) FAIL("export");
            fds[i] = p.fd;
        }
        if (!(child = fork())) {            // it only keeps them, until it is told to end
            prctl(PR_SET_PDEATHSIG, SIGKILL);
            int own = open_card();
            for (int i = 0; i < 3; i++) {
                struct drm_prime_handle p = {.fd = fds[i]};
                if (ioctl(own, DRM_IOCTL_PRIME_FD_TO_HANDLE, &p)) FAIL("import");
                close(fds[i]);
            }
            for (int i = 0; i < COUNT; i++) munmap((void *)buffers[i].map, buffers[i].size);
            close(card);
            nap(3600);
            return 0;
        }
        for (int i = 0; i < 3; i++) close(fds[i]);
        puts("ready"); fflush(stdout);
        run();
    } else {
        if (IS("again")) map(1 << 20, place(loose));
        if (IS("gap") || IS("again")) pthread_create(&thread, 0, gap, 0);
        if (IS("asks")) pthread_create(&thread, 0, asks, 0);
        if (IS("children")) pthread_create(&thread, 0, children, 0);
        if (IS("stuck")) pthread_create(&thread, 0, stuck, 0);
        if (IS("changes")) for (int i = 0; i < 2; i++) pthread_create(&thread, 0, changes, 0);
        if (IS("doorbell")) create(4096, AMDGPU_GEM_DOMAIN_DOORBELL, 0);
        if (!IS("processes") || child) { puts("ready"); fflush(stdout); }
        if (IS("compat")) {
            flags = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_32BIT, -1, 0);
            pthread_create(&thread, 0, run_thread, 0);
            // The signal for the end goes to the other thread, which ends the 32-bit code.
            sigset_t s; sigemptyset(&s); sigaddset(&s, SIGTERM); pthread_sigmask(SIG_BLOCK, &s, 0);
            pthread_t stopper; void *wait_end(void *); pthread_create(&stopper, 0, wait_end, 0);
            compat();
            if (!flags[0]) FAIL("no 32-bit code ran");
            pthread_join(thread, 0);
        } else {
            run();
        }
    }
    if (child > 0) {
        int status;
        kill(child, SIGTERM);
        if (waitpid(child, &status, 0) != child || status) { errno = 0; FAIL("the other process: %#x", status); }
    }
    if (IS("processes") && !child) return 0;
    if (IS("changes")) check_normal();
    puts("ok");
    return 0;
}
void *wait_end(void *a) { while (!ending) nap(0.01); flags[1] = 1; return a; }
