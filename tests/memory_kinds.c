/* For tests/suspend_memory.py: a program with every kind of memory, which it goes
 * on changing in many threads, and all of which it checks when it gets SIGUSR1.
 *
 *     memory_kinds SAYS DIR MB THREADS [soft-dirty|io-uring|file-server|filter|named-file|huge|signal-stack|buffers|own-buffers]
 *
 * It writes a line to the file SAYS for each check, "BAD ..." for the first thing
 * that is not as it was, and ends then. DIR is on a disk. */
#define _GNU_SOURCE
#include <errno.h>
#include <stddef.h>
#include <fcntl.h>
#include <linux/userfaultfd.h>
#include <linux/filter.h>
#include <linux/futex.h>
#include <linux/seccomp.h>
#include <linux/udmabuf.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/rseq.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define PAGE 4096ul
#define MB (1ul << 20)
#ifndef MADV_GUARD_INSTALL
#define MADV_GUARD_INSTALL 102
#endif
#ifndef UFFD_FEATURE_WP_ASYNC
#define UFFD_FEATURE_WP_ASYNC (1 << 15)
#endif
#ifndef UFFD_USER_MODE_ONLY
#define UFFD_USER_MODE_ONLY 1
#endif

static int says;
static pid_t first;
static volatile sig_atomic_t asked;
static const char *dir;

static void say(const char *how, ...) {
    char line[400];
    va_list all;
    va_start(all, how);
    int size = vsnprintf(line, sizeof line - 1, how, all);
    va_end(all);
    line[size++] = '\n';
    if (write(says, line, size) < 0) _exit(9);
}

#define BAD(...) do { say("BAD " __VA_ARGS__); kill(first, SIGKILL); _exit(1); } while (0)
#define MUST(what) ({ long done_ = (long)(what); if (done_ == -1) BAD("cannot %s: %s", #what, strerror(errno)); done_; })

static uint64_t mix(uint64_t x) {
    x ^= x >> 31; x *= 0x7fb5d329728ea185; x ^= x >> 27; x *= 0x81dadef4bc2dd44d; x ^= x >> 33;
    return x;
}

static void *area(size_t size, int access, int flags, int fd) {
    void *at = mmap(NULL, size, access, flags, fd, 0);
    if (at == MAP_FAILED) BAD("mmap: %s", strerror(errno));
    return at;
}
#define OWN (MAP_PRIVATE | MAP_ANONYMOUS)
#define RW (PROT_READ | PROT_WRITE)

/* Every third page is never touched, every fifth is written with zeros. */
static void fill(uint64_t *at, size_t size, uint64_t seed) {
    for (size_t page = 0; page < size / PAGE; page++) {
        if (page % 3 == 2) continue;
        for (size_t i = page * 512; i < page * 512 + 512; i++) at[i] = page % 5 == 4 ? 0 : mix(seed + i);
    }
}
static void check(const uint64_t *at, size_t size, uint64_t seed, const char *what) {
    for (size_t page = 0; page < size / PAGE; page++)
        for (size_t i = page * 512; i < page * 512 + 512; i++) {
            uint64_t want = page % 3 == 2 || page % 5 == 4 ? 0 : mix(seed + i);
            if (at[i] != want) BAD("%s: %lx at page %zu, not %lx", what, at[i], page, want);
        }
}

/* Threads: each has words of its own that it goes on counting up, on its stack, in
 * its thread-local memory and in the common heap. */
static __thread uint64_t local[600];
static _Atomic int round_of_checks, waiting, stops;
static int threads;
static _Atomic uint64_t work_done;

static int own_cpu(void) {
    struct rseq *it = (void *)((char *)__builtin_thread_pointer() + __rseq_offset);
    return ((volatile struct rseq *)it)->cpu_id;
}

static void check_cpu(void) {
    if (!__rseq_size) return;
    for (int tries = 0; tries < 200; tries++) {
        unsigned now;
        int before = own_cpu();
        syscall(SYS_getcpu, &now, NULL, NULL);
        if (before == (int)now) return;
    }
    BAD("the thread's processor is not the one it is told (%d)", own_cpu());
}

static void *counts(void *arg) {
    size_t number = (size_t)arg, words = 64 << 10;
    uint64_t *heap = malloc(words * 8), stack[4096], count = 1;
    for (size_t i = 0; i < words; i++) heap[i] = mix(number + i) + count;
    for (size_t i = 0; i < 4096; i++) stack[i] = mix(number ^ i) + count;
    for (size_t i = 0; i < 600; i++) local[i] = mix(number * 7 + i) + count;
    int seen = 0;
    for (;;) {
        size_t step = number % 2 ? 1 : 61;
        for (size_t i = 0; i < words; i += step) {
            if (heap[i] != mix(number + i) + count) BAD("heap of thread %zu", number);
            heap[i]++;
        }
        for (size_t i = 0; i < words; i++) if (i % step) heap[i]++;
        for (size_t i = 0; i < 4096; i++) if (stack[i]++ != mix(number ^ i) + count) BAD("stack of thread %zu", number);
        for (size_t i = 0; i < 600; i++) if (local[i]++ != mix(number * 7 + i) + count) BAD("local of thread %zu", number);
        count++;
        atomic_fetch_add(&work_done, 1);
        check_cpu();
        if (atomic_load(&stops)) return NULL;
        int now = atomic_load(&round_of_checks);
        if (now != seen) {
            for (size_t i = 0; i < words; i++) if (heap[i] != mix(number + i) + count) BAD("heap of thread %zu", number);
            seen = now;
            atomic_fetch_add(&waiting, 1);
        }
        if (threads > 16) usleep(number * 37 % 5000);
    }
}

/* One that reads a file into its memory without the page cache, again and again. */
static void *reads(void *arg) {
    int fd = *(int *)arg;
    uint64_t *buffer = area(4 * MB, RW, OWN, -1);
    for (int i = 0;; i++) {
        off_t at = i % 4 * (4 * MB);
        MUST(pread(fd, buffer, 4 * MB, at));
        for (size_t j = 0; j < 4 * MB / 8; j += 63)
            if (buffer[j] != mix(at / 8 + j)) BAD("what was read from a file");
        usleep(300);
    }
    return NULL;
}

/* Two that wake each other. */
static uint32_t *ball;
static void *plays(void *arg) {
    uint32_t me = (size_t)arg;
    for (uint32_t turn = me;; turn += 2) {
        uint32_t now;
        while ((now = __atomic_load_n(ball, __ATOMIC_SEQ_CST)) != turn) {
            if ((int32_t)(now - turn) > 0) BAD("a turn was lost");
            syscall(SYS_futex, ball, FUTEX_WAIT_PRIVATE, now, NULL, NULL, 0);
        }
        __atomic_store_n(ball, turn + 1, __ATOMIC_SEQ_CST);
        syscall(SYS_futex, ball, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
        if (turn % 1000 < 2) usleep(1000);
    }
}

static _Atomic uint64_t ticks;
static void ticked(int signal) { (void)signal; atomic_fetch_add(&ticks, 1); }
static void was_asked(int signal) { (void)signal; asked = 1; }

/* The written pages of an area that the kernel watches. */
static void written(void *at, size_t size, char *to) {
    struct { uint64_t from, to, kinds; } found[600];
    int fd = MUST(open("/proc/self/pagemap", O_RDONLY));
    uint64_t ask[12] = {96, 0, (uintptr_t)at, (uintptr_t)at + size, 0, (uintptr_t)found, 600, 0, 0, 2, 0, 2};
    memset(to, 0, size / PAGE);
    long count = MUST(ioctl(fd, 0xc0606610, ask));
    if (ask[4] != ask[3]) BAD("too many written pieces");
    for (long i = 0; i < count; i++)
        for (uint64_t page = found[i].from; page < found[i].to; page += PAGE) to[(page - (uintptr_t)at) / PAGE] = 1;
    close(fd);
}

static uint64_t entry(const void *at) {
    int fd = MUST(open("/proc/self/pagemap", O_RDONLY));
    uint64_t it = 0;
    MUST(pread(fd, &it, 8, (uintptr_t)at / PAGE * 8));
    close(fd);
    return it;
}

static int readable(const void *at) {
    char byte;
    struct iovec to = {&byte, 1}, from = {(void *)at, 1};
    return process_vm_readv(getpid(), &to, 1, &from, 1, 0) == 1;
}

static int file(const char *name, size_t size, uint64_t seed, int flags) {
    char path[400];
    snprintf(path, sizeof path, "%s/%s", dir, name);
    int fd = MUST(open(path, O_RDWR | O_CREAT | O_TRUNC, 0600));
    unlink(path);
    uint64_t *at = NULL;
    MUST(ftruncate(fd, size));
    at = area(size, RW, MAP_SHARED, fd);
    for (size_t i = 0; i < size / 8; i++) at[i] = mix(seed + i);
    munmap(at, size);
    MUST(fsync(fd));
    MUST(fcntl(fd, F_SETFL, flags));
    return fd;
}

/* A private mapping of a file in which some pages were changed, one to zeros. */
static void change(uint64_t *at, size_t size) {
    for (size_t page = 0; page < size / PAGE; page += 2)
        for (size_t i = page * 512; i < page * 512 + 512; i++) at[i] = page % 4 ? mix(i + 99) : 0;
}
static void check_changed(uint64_t *at, size_t size, uint64_t seed, const char *what) {
    for (size_t i = 0; i < size / 8; i++) {
        size_t page = i / 512;
        uint64_t want = page % 2 ? mix(seed + i) : page % 4 ? mix(i + 99) : 0;
        if (at[i] != want) BAD("%s: %lx in page %zu, not %lx", what, at[i], page, want);
    }
}

/* Graphics buffers that the kernel makes of memfds (`/dev/udmabuf`), as Mesa's software driver
 * has them. The first is of a memfd that is mapped too, shared, and private with half of its pages
 * changed before the buffer was made and half after. The second is of pieces of two memfds that are closed
 * again. In the first page of the first, somebody outside writes the number of the next check, or this
 * program itself (`own-buffers`). */
#define BUFFER (4 * MB)
static uint64_t *lent, *lent_file, *lent_copy, *pieced;
static int draws_itself;

static int sealed(uint64_t seed) {
    int fd = MUST(memfd_create("lent", MFD_ALLOW_SEALING));
    MUST(ftruncate(fd, BUFFER));
    uint64_t *at = area(BUFFER, RW, MAP_SHARED, fd);
    for (size_t i = 0; i < BUFFER / 8; i++) at[i] = i < 512 ? 0 : mix(seed + i);
    munmap(at, BUFFER);
    MUST(fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK));
    return fd;
}

static void make_buffers(int no_memfd) {
    int device = MUST(open("/dev/udmabuf", O_RDWR));
    /* It takes nothing else, and nothing else can be done with it. */
    struct udmabuf_create of = {.memfd = no_memfd, .flags = UDMABUF_FLAGS_CLOEXEC, .size = BUFFER};
    if (ioctl(device, UDMABUF_CREATE, &of) >= 0) BAD("a buffer of a file on a disk");
    if (mmap(NULL, PAGE, PROT_READ, MAP_SHARED, device, 0) != MAP_FAILED) BAD("the device can be mapped");
    char byte = 0;
    if (read(device, &byte, 1) >= 0 || write(device, &byte, 1) >= 0) BAD("the device can be read or written");

    int file = of.memfd = sealed(100);
    lent_file = area(BUFFER, RW, MAP_SHARED, file);
    lent_copy = area(BUFFER, RW, MAP_PRIVATE, file);
    change(lent_copy, BUFFER / 2);
    int buffer = MUST(ioctl(device, UDMABUF_CREATE, &of));
    for (size_t i = BUFFER / 16; i < BUFFER / 8; i++)
        if (i / 512 % 2 == 0) lent_copy[i] = i / 512 % 4 ? mix(i + 99) : 0;
    lent = area(BUFFER, RW, MAP_SHARED, buffer);
    if (mmap(NULL, BUFFER, RW, MAP_PRIVATE, buffer, 0) != MAP_FAILED) BAD("a private mapping of a buffer");

    int one = sealed(200), two = sealed(300);
    struct { struct udmabuf_create_list head; struct udmabuf_create_item of[2]; } list = {
        {UDMABUF_FLAGS_CLOEXEC, 2}, {{one, 0, MB, MB}, {two, 0, 2 * MB, MB}}};
    pieced = area(2 * MB, RW, MAP_SHARED, MUST(ioctl(device, UDMABUF_CREATE_LIST, &list)));
    close(one);
    close(two);
}

static void check_buffers(uint64_t number) {
    for (size_t i = 0; draws_itself && i < 512; i++) lent[i] = number;
    for (size_t i = 0; i < 512; i++)
        if (lent[i] != number || lent_file[i] != number) BAD("a buffer has %lx, its file %lx, not %lx", lent[i], lent_file[i], number);
    for (size_t i = 512; i < BUFFER / 8; i++)
        if (lent[i] != mix(100 + i) || lent_file[i] != mix(100 + i)) BAD("a buffer, or its file, at %zu", i);
    check_changed(lent_copy, BUFFER, 100, "a private mapping of a buffer's file");
    for (size_t i = 0; i < MB / 8; i++)
        if (pieced[i] != mix(200 + MB / 8 + i) || pieced[MB / 8 + i] != mix(300 + 2 * MB / 8 + i)) BAD("a buffer of two files");
}

int main(int count, char **args) {
    if (count < 5) return 2;
    says = open(args[1], O_WRONLY | O_CREAT | O_APPEND, 0600);
    dir = args[2];
    size_t size = strtoul(args[3], NULL, 0) * MB;
    threads = atoi(args[4]);
    const char *mode = count > 5 ? args[5] : "";
    first = getpid();
    signal(SIGUSR1, was_asked);

    /* Shared with a child, which goes on writing to it, and writes to memory of ours
     * from outside, as Wine's server does. */
    _Atomic uint64_t *common = area(2 * MB, RW, MAP_SHARED | MAP_ANONYMOUS, -1);
    uint64_t *from_outside = area(MB, RW, OWN, -1);
    memset(from_outside, 0, MB);
    uint64_t *since_fork = area(4 * MB, RW, OWN, -1);
    fill(since_fork, 4 * MB, 40);
    uint64_t *not_forked = area(MB, RW, OWN, -1);
    fill(not_forked, MB, 41);
    MUST(madvise(not_forked, MB, MADV_DONTFORK));
    pid_t child = MUST(fork());
    if (!child) {
        prctl(PR_SET_PDEATHSIG, SIGKILL);
        sleep(1);
        for (uint64_t i = 1;; i++) {
            for (size_t j = 0; j < 2 * MB / 8; j += 511)
                if (atomic_load(&common[j]) != i - 1) BAD("shared memory");
                else atomic_store(&common[j], i);
            uint64_t *there = &from_outside[i * 517 % (MB / 8)], had, now = i;
            struct iovec to = {&had, 8}, from = {there, 8};
            static uint64_t mine[MB / 8];
            if (process_vm_readv(first, &to, 1, &from, 1, 0) != 8) BAD("reading from outside: %s", strerror(errno));
            if (had != mine[i * 517 % (MB / 8)]) BAD("what was written from outside is lost");
            to.iov_base = &now;
            if (process_vm_writev(first, &to, 1, &from, 1, 0) != 8) BAD("writing from outside");
            mine[i * 517 % (MB / 8)] = i;
            if (i % 200 == 0) check(since_fork, 4 * MB, 40, "a child's copy");
            usleep(200);
        }
    }
    MUST(prctl(PR_SET_PTRACER, child, 0, 0, 0));

    /* From here on it is all its own. */
    uint64_t *plain = area(size, RW, OWN, -1);
    fill(plain, size, 1);
    size_t huge = 16 * MB;
    uint64_t *big = area(huge + 2 * MB, RW, OWN, -1);
    big = (void *)(((uintptr_t)big + 2 * MB - 1) & ~(2 * MB - 1));
    madvise(big, huge, MADV_HUGEPAGE);
    fill(big, huge, 2);

    /* What the program itself may not read, or not write. */
    static const int accesses[] = {PROT_NONE, PROT_READ, PROT_WRITE, PROT_READ | PROT_EXEC};
    uint64_t *closed[4];
    for (int i = 0; i < 4; i++) {
        closed[i] = area(MB, RW, OWN, -1);
        fill(closed[i], MB, 10 + i);
        if (i == 3) memcpy(closed[i], "\xb8\x2a\x00\x00\x00\xc3", 6);
        MUST(mprotect(closed[i], MB, accesses[i]));
    }

    int on_disk = file("mapped", 4 * MB, 20, 0);
    uint64_t *of_file = area(4 * MB, RW, MAP_PRIVATE, on_disk);
    change(of_file, 4 * MB);
    int image = MUST(memfd_create("image", 0));
    MUST(ftruncate(image, 4 * MB));
    uint64_t *all = area(4 * MB, RW, MAP_SHARED, image);
    for (size_t i = 0; i < 4 * MB / 8; i++) all[i] = mix(30 + i);
    uint64_t *of_memfd = area(4 * MB, RW, MAP_PRIVATE, image);
    change(of_memfd, 4 * MB);
    MUST(mprotect(of_memfd, 4 * MB, PROT_READ | PROT_EXEC));

    uint64_t *locked = area(64 * 1024, RW, OWN, -1);
    int is_locked = !mlock(locked, 64 * 1024);
    fill(locked, 64 * 1024, 50);

    size_t watched_size = 4 * MB;
    uint64_t *watched = area(watched_size, RW, OWN, -1);
    fill(watched, watched_size, 60);
    int watch = syscall(SYS_userfaultfd, O_CLOEXEC | O_NONBLOCK | UFFD_USER_MODE_ONLY), is_watched = 0;
    if (watch >= 0) {
        struct uffdio_api api = {.api = UFFD_API, .features = UFFD_FEATURE_WP_ASYNC | (1 << 13)};
        struct uffdio_register put = {.range = {(uintptr_t)watched, watched_size}, .mode = UFFDIO_REGISTER_MODE_WP};
        struct uffdio_writeprotect protect = {.range = put.range, .mode = UFFDIO_WRITEPROTECT_MODE_WP};
        madvise(watched, watched_size, MADV_NOHUGEPAGE);
        is_watched = !ioctl(watch, UFFDIO_API, &api) && !ioctl(watch, UFFDIO_REGISTER, &put)
            && !ioctl(watch, UFFDIO_WRITEPROTECT, &protect);
    }
    static char was_written[1024], is_written[1024];
    if (is_watched) {
        for (size_t page = 0; page < 1024; page += 7) if (page % 3 != 2) watched[page * 512] = watched[page * 512];
        for (size_t page = 0; page < 1024; page += 7) if (page % 3 != 2) *(volatile uint64_t *)&watched[page * 512] += 0;
        written(watched, watched_size, was_written);
    }

    /* A page in the middle that nobody may touch, without a mapping of its own. */
    uint64_t *guarded = area(MB, RW, OWN, -1);
    fill(guarded, MB, 70);
    int has_guard = !madvise(guarded + 512 * 5, PAGE, MADV_GUARD_INSTALL);

    uint64_t *merged = area(MB, RW, OWN, -1);
    fill(merged, MB, 80);
    madvise(merged, MB, MADV_MERGEABLE);
    uint64_t *freed = area(MB, RW, OWN, -1);
    fill(freed, MB, 90);
    madvise(freed, MB, MADV_FREE);
    /* Many small pieces. */
    size_t pieces = 3000;
    char *small = area(pieces * 2 * PAGE, RW, OWN, -1);
    for (size_t i = 0; i < pieces; i++) {
        memset(small + i * 2 * PAGE, i % 251 + 1, PAGE);
        MUST(mprotect(small + (i * 2 + 1) * PAGE, PAGE, PROT_NONE));
    }
    /* Memory that is on its way through a pipe without a copy. */
    int through[2];
    MUST(pipe(through));
    char *sent = area(4 * PAGE, RW, OWN, -1);
    memset(sent, 77, 4 * PAGE);
    struct iovec piece = {sent, 4 * PAGE};
    MUST(vmsplice(through[1], &piece, 1, 0));

    if (!strcmp(mode, "io-uring")) {
        char ring[120] = {0};
        MUST(syscall(SYS_io_uring_setup, 8, ring));
    }
    draws_itself = !strcmp(mode, "own-buffers");
    if (draws_itself || !strcmp(mode, "buffers")) make_buffers(on_disk);
    if (!strcmp(mode, "file-server")) MUST(open("/dev/fuse", O_RDWR));
    /* One that ends whoever gives memory back. */
    if (!strcmp(mode, "filter")) {
        struct sock_filter what[] = {
            BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
            BPF_JUMP(BPF_JMP | BPF_JEQ, SYS_madvise, 0, 3),
            BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, args[2])),
            BPF_JUMP(BPF_JMP | BPF_JEQ, MADV_DONTNEED, 0, 1),
            BPF_STMT(BPF_RET, SECCOMP_RET_KILL_PROCESS),
            BPF_STMT(BPF_RET, SECCOMP_RET_ALLOW),
        };
        struct sock_fprog all = {sizeof what / sizeof *what, what};
        MUST(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0));
        MUST(prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &all));
    }
    /* A file with a name, which somebody may cut after its first page. */
    uint64_t *named = NULL;
    if (!strcmp(mode, "named-file")) {
        char path[400];
        snprintf(path, sizeof path, "%s/a named file", dir);
        int fd = MUST(open(path, O_RDWR | O_CREAT | O_TRUNC, 0600));
        MUST(ftruncate(fd, 4 * MB));
        named = area(4 * MB, RW, MAP_PRIVATE, fd);
        for (size_t i = 0; i < 4 * MB / 8; i++) named[i] = mix(i + 7);
        close(fd);
    }
    /* One word in each huge page, if the system gives any. */
    char *sparse = NULL;
    size_t blocks = 200;
    if (!strcmp(mode, "huge")) {
        sparse = area((blocks + 1) * 2 * MB, RW, OWN, -1);
        sparse = (void *)(((uintptr_t)sparse + 2 * MB - 1) & ~(2 * MB - 1));
        MUST(madvise(sparse, blocks * 2 * MB, MADV_HUGEPAGE));
        for (size_t i = 0; i < blocks; i++) *(uint64_t *)(sparse + i * 2 * MB) = i + 1;
    }
    int tracks = !strcmp(mode, "soft-dirty");
    if (tracks) {
        int fd = MUST(open("/proc/self/clear_refs", O_WRONLY));
        MUST(write(fd, "4", 1));
        close(fd);
        for (size_t page = 0; page < size / PAGE; page += 30) *(volatile uint64_t *)&plain[page * 512] += 0;
    }

    struct sigaction tick = {.sa_handler = ticked, .sa_flags = SA_RESTART};
    if (!strcmp(mode, "signal-stack")) {
        static stack_t own = {.ss_size = 256 << 10};
        own.ss_sp = area(own.ss_size, RW, OWN, -1);
        memset(own.ss_sp, 0x5a, own.ss_size);
        MUST(sigaltstack(&own, NULL));
        tick.sa_flags |= SA_ONSTACK;
    }
    sigaction(SIGALRM, &tick, NULL);
    struct itimerspec every = {{0, 3000000}, {0, 3000000}};
    timer_t timer;
    MUST(timer_create(CLOCK_MONOTONIC, NULL, &timer));
    MUST(timer_settime(timer, 0, &every, NULL));

    pthread_attr_t attributes;
    pthread_attr_init(&attributes);
    pthread_attr_setstacksize(&attributes, 256 << 10);
    pthread_t it;
    int direct = file("read", 16 * MB, 0, O_DIRECT);
    pthread_create(&it, &attributes, reads, &direct);
    ball = area(PAGE, RW, OWN, -1);
    *ball = 0;
    pthread_create(&it, &attributes, plays, (void *)0);
    pthread_create(&it, &attributes, plays, (void *)1);
    for (size_t i = 0; i < (size_t)threads; i++)
        if (pthread_create(&it, &attributes, counts, (void *)i)) BAD("a thread");
    if (tracks) {
        int fd = MUST(open("/proc/self/clear_refs", O_WRONLY));
        MUST(write(fd, "4", 1));
        close(fd);
        for (size_t page = 0; page < size / PAGE; page += 30) *(volatile uint64_t *)&plain[page * 512] += 0;
    }
    say("ready %d locked %d watched %d guard %d", first, is_locked, is_watched, has_guard);

    for (int checks = 1;; checks++) {
        while (!asked) { usleep(1000); check_cpu(); }
        asked = 0;
        if (tracks)
            for (size_t page = 0; page < size / PAGE; page++)
                if (page % 3 != 2 && (entry(&plain[page * 512]) >> 55 & 1) != (page % 30 == 0))
                    BAD("page %zu is said to be %s", page, page % 30 ? "written" : "not written");
        check(plain, size, 1, "plain memory");
        check(big, huge, 2, "huge pages");
        for (int i = 0; i < 4; i++) {
            if (i == 3 && ((int (*)(void))closed[3])() != 42) BAD("code");
            FILE *maps = fopen("/proc/self/maps", "r");
            char line[300], want[] = "----";
            unsigned long from, to;
            char has[5] = "";
            while (fgets(line, sizeof line, maps))
                if (sscanf(line, "%lx-%lx %4s", &from, &to, has) == 3 && from <= (uintptr_t)closed[i] && to > (uintptr_t)closed[i]) break;
            fclose(maps);
            if (accesses[i] & PROT_READ) want[0] = 'r';
            if (accesses[i] & PROT_WRITE) want[1] = 'w';
            if (accesses[i] & PROT_EXEC) want[2] = 'x';
            want[3] = 'p';
            if (strcmp(has, want)) BAD("access %s, not %s", has, want);
            MUST(mprotect(closed[i], MB, RW));
            uint64_t code = closed[i][0];
            if (i == 3) closed[i][0] = mix(13);
            check(closed[i], MB, 10 + i, "closed memory");
            closed[i][0] = code;
            MUST(mprotect(closed[i], MB, accesses[i]));
        }
        check_changed(of_file, 4 * MB, 20, "a mapped file");
        check_changed(of_memfd, 4 * MB, 30, "a mapped memfd");
        for (size_t i = 0; i < 4 * MB / 8; i++) if (all[i] != mix(30 + i)) BAD("a shared memfd");
        check(since_fork, 4 * MB, 40, "what a child has too");
        check(not_forked, MB, 41, "what a child has not");
        check(locked, 64 * 1024, 50, "locked memory");
        check(guarded, 5 * PAGE, 70, "guarded memory");
        if (has_guard && readable(guarded + 512 * 5)) BAD("the guard page is gone");
        for (size_t i = 6 * 512; i < MB / 8; i++) {
            size_t page = i / 512;
            if (guarded[i] != (page % 3 == 2 || page % 5 == 4 ? 0 : mix(70 + i))) BAD("guarded memory");
        }
        check(merged, MB, 80, "merged memory");
        if (lent) check_buffers(checks);
        for (size_t i = 0; named && i < 512; i++) if (named[i] != mix(i + 7)) BAD("a file with a name");
        for (size_t i = 0; sparse && i < blocks; i++)
            if (*(uint64_t *)(sparse + i * 2 * MB) != i + 1) BAD("a huge page");
        for (size_t i = 0; i < MB / 8; i++) {
            size_t page = i / 512;
            if (freed[i] && freed[i] != (page % 3 == 2 || page % 5 == 4 ? 0 : mix(90 + i))) BAD("freed memory");
        }
        for (size_t i = 0; i < pieces; i++)
            for (size_t j = 0; j < PAGE; j++)
                if (small[i * 2 * PAGE + j] != (char)(i % 251 + 1)) BAD("small piece %zu", i);
        if (is_watched) {
            written(watched, watched_size, is_written);
            if (memcmp(is_written, was_written, sizeof is_written)) BAD("the written pages of watched memory");
            check(watched, watched_size, 60, "watched memory");
        }
        char got[4 * PAGE];
        MUST(read(through[0], got, sizeof got));
        for (size_t i = 0; i < sizeof got; i++) if (got[i] != 77) BAD("what went through a pipe");
        MUST(vmsplice(through[1], &piece, 1, 0));
        uint64_t had = atomic_load(&ticks), did = atomic_load(&work_done);
        uint32_t turn = __atomic_load_n(ball, __ATOMIC_SEQ_CST);
        atomic_store(&waiting, 0);
        atomic_fetch_add(&round_of_checks, 1);
        for (int i = 0; atomic_load(&waiting) < threads; i++) {
            if (i > 60000) BAD("only %d of %d threads go on", atomic_load(&waiting), threads);
            usleep(1000);
        }
        /* On a busy computer each may wait long for its turn. */
        for (int i = 0; atomic_load(&ticks) == had; usleep(1000)) if (i++ > 20000) BAD("the timer stands still");
        for (int i = 0; threads && atomic_load(&work_done) == did; usleep(1000)) if (i++ > 20000) BAD("no work is done");
        for (int i = 0; __atomic_load_n(ball, __ATOMIC_SEQ_CST) == turn; usleep(1000))
            if (i++ > 20000) BAD("two threads do not wake each other");
        if (waitpid(child, NULL, WNOHANG)) BAD("the child has ended");
        say("ok %d", checks);
    }
}
