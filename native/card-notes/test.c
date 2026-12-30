/*
 * The test of card_notes.c. Built twice: with KERNEL as a library that answers in the
 * place of the kernel, and as the program that asks. The notes are read as
 * notes.rs does: found by their mark in the library's own memory.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <unistd.h>

#define IOC(number, size) (3ul << 30 | (unsigned long)(size) << 16 | 'd' << 8 | (number))
struct va { uint32_t handle, pad, operation, flags; uint64_t addr, offset, size, more[3]; };
struct lent { uint64_t addr, size; uint32_t flags, handle; };
struct context { uint32_t operation, flags, id; int32_t priority; };
struct sync_fd { uint32_t handle, flags; int32_t fd; uint32_t pad; };
struct timeline { uint64_t handles, points; int64_t limit; uint32_t count, flags, first, pad; };
struct idle { uint32_t handle, flags; int64_t limit; };

#ifdef KERNEL
int next_in = 9;
int number_of_file[1024];
int64_t limit_seen;
int fails;
/* What another thread does as soon as the kernel has given a number back, before the one
 * that gave it back hears of it. */
void *(*meanwhile)(void *);

int ioctl(int fd, unsigned long request, ...)
{
    static _Atomic uint32_t handles = 1;
    va_list list;
    va_start(list, request);
    void *argument = va_arg(list, void *);
    va_end(list);
    (void)fd;
    if (fails) {
        errno = fails;
        return -1;
    }
    switch (request & 0xff) {
    case 0x51: ((struct lent *)argument)->handle = atomic_fetch_add(&handles, 1); break;
    case 0x42: if (((struct context *)argument)->operation == 1) *(uint32_t *)argument = 7; break;
    /* Any file will do for one: each is another one, as the kernel's are. */
    case 0xc1: ((struct sync_fd *)argument)->fd = memfd_create("syncobj_file", 0); break;
    case 0xc2: ((struct sync_fd *)argument)->handle = next_in++; break;
    case 0x47: limit_seen = ((struct idle *)argument)->limit; break;
    case 0xca: limit_seen = ((struct timeline *)argument)->limit; break;
    }
    if (meanwhile && ((request & 0xff) == 0xc0 || ((request & 0xff) == 0x42 && ((struct context *)argument)->operation == 2))) {
        pthread_t other;
        void *(*work)(void *) = meanwhile;
        meanwhile = 0;
        pthread_create(&other, 0, work, 0);
        pthread_join(other, 0);
    }
    return 0;
}

int open(const char *path, int flags, ...)
{
    int fd;
    if (sscanf(path, "/proc/self/fdinfo/%d", &fd) != 1) return openat(AT_FDCWD, path, flags, 0600);
    char text[200];
    int size = snprintf(text, sizeof text, "pos:\t0\ndrm-driver:\t%s\ndrm-client-id:\t%d\n", fd == 77 ? "i915" : "amdgpu", number_of_file[fd]);
    int to = memfd_create("info", 0);
    if (write(to, text, size) != size) abort();
    lseek(to, 0, SEEK_SET);
    return to;
}
#else
extern int number_of_file[1024];
extern int64_t limit_seen;
extern int fails, next_in;
extern void *(*meanwhile)(void *);
int ioctl(int, unsigned long, ...);

struct note { uint64_t who, key, a, b; };
struct head {
    char mark[16];
    uint32_t version, most;
    struct note *all;
    uint32_t count, broken, busy, pad;
    int64_t ahead;
};
static struct head *head;
#define CHECK(what) ((what) ? (void)0 : (printf("line %d: not so: %s\n", __LINE__, #what), exit(1)))

static void find_head(void)
{
    char line[512], access;
    unsigned long from, to;
    FILE *maps = fopen("/proc/self/maps", "r");
    while (!head && fgets(line, sizeof line, maps))
        if (strstr(line, "/ferestre-card-notes.so") && sscanf(line, "%lx-%lx r%c", &from, &to, &access) == 3 && access == 'w')
            for (; from < to && !head; from += 16)
                if (!memcmp((void *)from, "ferestre notes\n", 16)) head = (void *)from;
    fclose(maps);
}

static const struct note *get(int fd, int kind, uint64_t key)
{
    for (uint32_t i = 0; i < head->count; i++)
        if (head->all[i].who == ((uint64_t)fd << 32 | kind) && head->all[i].key == key) return &head->all[i];
    return 0;
}
static int count(int fd, int kind)
{
    int all = 0;
    for (uint32_t i = 0; i < head->count; i++) all += head->all[i].who == ((uint64_t)fd << 32 | kind);
    return all;
}
static const struct note *first(int fd, int kind)
{
    for (uint32_t i = 0; i < head->count; i++)
        if (head->all[i].who == ((uint64_t)fd << 32 | kind)) return &head->all[i];
    return 0;
}
enum { MAP = 1, UNMAP, CLEAR, REPLACE, PRT = 16 };
static void va(int fd, int operation, int flags, uint64_t addr, uint64_t size)
{
    struct va it = { .operation = operation, .flags = flags, .addr = addr, .size = size };
    CHECK(!ioctl(fd, IOC(0x48, sizeof it), &it));
}

/* Each thread has a file and a part of the addresses, and a plain list of its pages. */
enum { THREADS = 8, PAGES = 512, PAGE = 4096 };
static char pages[THREADS][PAGES];
static void *work(void *which)
{
    uint64_t me = (uintptr_t)which, base = 0xffff800100000000ull + (me << 32);
    unsigned seed = me + 1;
    int fd = 100 + me % 3;
    for (int i = 0; i < 60000; i++) {
        uint64_t at = rand_r(&seed) % PAGES, size = 1 + rand_r(&seed) % 64;
        if (at + size > PAGES) size = PAGES - at;
        int operation = rand_r(&seed) % 5;
        if (operation < 2) va(fd, REPLACE, PRT, base + at * PAGE, size * PAGE);
        else if (operation < 4) va(fd, CLEAR, 0, base + at * PAGE, size * PAGE);
        else va(fd, MAP, 6, base + at * PAGE, size * PAGE); /* a buffer: changes nothing */
        if (operation < 4) memset(pages[me] + at, operation < 2, size);
        struct idle idle = { 1, 0, 5 };
        if (!(i % 64)) ioctl(fd, IOC(0x47, sizeof idle), &idle);
    }
    return 0;
}

static void *share_3(void *none)
{
    struct sync_fd out = { 3, 0, -1, 0 };
    ioctl(5, IOC(0xc1, sizeof out), &out);
    return none;
}
static void *context_7(void *none)
{
    struct context context = { 1, 0, 0, 512 };
    ioctl(5, IOC(0x42, sizeof context), &context);
    return none;
}

int main(void)
{
    find_head();
    CHECK(head && head->version == 2 && head->count == 0);
    for (int i = 0; i < 1024; i++) number_of_file[i] = 5000 + i;

    /* Ranges: whole, within one, cut in the middle, at the ends, and over several. */
    va(5, MAP, PRT, 0x10000, 0x10000);
    CHECK(get(5, 1, 0)->a == 5005 && get(5, 1, 0)->b == 1);
    va(5, REPLACE, PRT, 0x12000, 0x1000);
    CHECK(count(5, 2) == 1 && get(5, 2, 0x10000)->a == 0x10000);
    va(5, REPLACE, 6, 0x12000, 0x1000); /* memory within it */
    CHECK(count(5, 2) == 1);
    va(5, CLEAR, 0, 0x14000, 0x1000);
    CHECK(count(5, 2) == 2 && get(5, 2, 0x10000)->a == 0x4000 && get(5, 2, 0x15000)->a == 0xb000);
    va(5, MAP, PRT, 0x30000, 0x1000);
    va(5, CLEAR, 0, 0x13000, 0x20000);
    CHECK(count(5, 2) == 1 && get(5, 2, 0x10000)->a == 0x3000);
    va(5, UNMAP, PRT, 0x10000, 0x3000);
    CHECK(count(5, 2) == 0);
    /* The same file by two descriptors has one set of addresses. */
    number_of_file[8] = number_of_file[5];
    va(5, MAP, PRT, 0x10000, 0x10000);
    va(8, CLEAR, 0, 0x10000, 0x10000);
    CHECK(count(5, 2) == 0 && count(8, 2) == 0);
    va(5, MAP, PRT, 0x10000, 0x10000);
    va(8, CLEAR, 0, 0x14000, 0x4000);
    CHECK(count(5, 2) == 2 && get(5, 2, 0x10000)->a == 0x4000 && get(5, 2, 0x18000)->a == 0x8000);
    va(8, REPLACE, PRT, 0x12000, 0x8000);
    CHECK(get(5, 2, 0x10000)->a == 0x2000 && get(8, 2, 0x12000)->a == 0x8000 && get(5, 2, 0x1a000)->a == 0x6000);
    va(5, REPLACE, PRT, 0x13000, 0x1000); /* within what the other one has noted */
    CHECK(count(5, 2) == 2 && count(8, 2) == 1);
    va(5, UNMAP, PRT, 0x10000, 0x10000);
    CHECK(count(5, 2) == 0 && count(8, 2) == 0);
    number_of_file[8] = 5008;
    /* Another file with the same addresses is not mixed up with it. */
    va(5, MAP, PRT, 0x10000, 0x1000);
    va(6, MAP, PRT, 0x10000, 0x2000);
    va(6, CLEAR, 0, 0, 0x100000);
    CHECK(count(5, 2) == 1 && count(6, 2) == 0);

    struct lent lent = { 0x7000000, 0x5000, 0xf, 0 };
    CHECK(!ioctl(5, IOC(0x51, sizeof lent), &lent));
    CHECK(get(5, 3, lent.handle)->a == 0x7000000 && get(5, 3, lent.handle)->b == (0x5000 << 8 | 0xf));
    struct context context = { 1, 0, 0, -512 };
    ioctl(5, IOC(0x42, sizeof context), &context);
    CHECK((int64_t)get(5, 4, 7)->a == -512);
    context = (struct context){ 2, 0, 7, 0 };
    ioctl(5, IOC(0x42, sizeof context), &context);
    CHECK(count(5, 4) == 0);
    enum { SHARED = 5, HANDED };
    struct rlimit few, was;
    getrlimit(RLIMIT_NOFILE, &was);
    was.rlim_cur = was.rlim_max < 4096 ? was.rlim_max : 4096;
    setrlimit(RLIMIT_NOFILE, &was);
    struct sync_fd out = { 3, 0, -1, 0 }, file = { 4, 1, -1, 0 }, in = { 0, 0, 0, 0 };
    ioctl(5, IOC(0xc1, sizeof out), &out);
    ioctl(5, IOC(0xc1, sizeof file), &file);
    CHECK(count(5, SHARED) == 1 && count(5, HANDED) == 1 && get(5, SHARED, 3)->b == 0);
    int own = first(5, HANDED)->key;
    CHECK(own >= 1024 && own != out.fd && fcntl(own, F_GETFD) == FD_CLOEXEC);
    /* Taken in again, also as a copy of the descriptor, it is the same one. */
    in.fd = dup(out.fd);
    ioctl(5, IOC(0xc2, sizeof in), &in);
    CHECK(in.handle == 9 && get(5, SHARED, 9)->a == get(5, SHARED, 3)->a && get(5, SHARED, 9)->b == 0);
    /* The same, by another descriptor of the card file. */
    number_of_file[7] = number_of_file[5];
    ioctl(7, IOC(0xc2, sizeof in), &in);
    CHECK(in.handle == 10 && get(7, SHARED, 10)->a == get(5, SHARED, 3)->a);
    /* Another card file, or what is not from here at all: anybody may have that. */
    ioctl(6, IOC(0xc2, sizeof in), &in);
    CHECK(in.handle == 11 && get(6, SHARED, 11)->b == 1);
    in.fd = file.fd;
    ioctl(5, IOC(0xc2, sizeof in), &in);
    CHECK(in.handle == 12 && get(5, SHARED, 12)->b == 1 && get(5, SHARED, 12)->a != get(5, SHARED, 3)->a);
    /* Only with its last number does our own descriptor go. */
    uint32_t gone[2] = { 3, 0 };
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(!get(5, SHARED, 3) && count(5, HANDED) == 1 && fcntl(own, F_GETFD) != -1);
    gone[0] = 9;
    ioctl(7, IOC(0xc0, sizeof gone), gone); /* noted at 5, and given back by 7 */
    CHECK(!get(5, SHARED, 9) && count(5, HANDED) == 1);
    gone[0] = 10;
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(!get(7, SHARED, 10) && count(5, HANDED) == 0 && fcntl(own, F_GETFD) == -1);
    /* What the program has at that number is not closed. */
    gone[0] = 3;
    ioctl(5, IOC(0xc1, sizeof out), &out);
    own = first(5, HANDED)->key;
    CHECK(dup2(1, own) == own);
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(count(5, HANDED) == 0 && fcntl(own, F_GETFD) != -1);
    close(own);
    /* No descriptor is left for us: said, and the program has its own. */
    few = was;
    int next = dup(1);
    close(next);
    few.rlim_cur = next + 1;
    setrlimit(RLIMIT_NOFILE, &few);
    ioctl(5, IOC(0xc1, sizeof out), &out);
    setrlimit(RLIMIT_NOFILE, &was);
    CHECK(out.fd == next && (int64_t)first(5, HANDED)->key < 0);
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(count(5, HANDED) == 0);

    /* One that hands the same out all the time keeps its descriptors. */
    for (int i = 0; i < 100; i++) {
        ioctl(5, IOC(0xc1, sizeof out), &out);
        close(out.fd);
    }
    CHECK(get(5, SHARED, 3) && count(5, HANDED) == 16);
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(count(5, HANDED) == 0);

    /* A card file that is open twice, and one of the two becomes another file: its notes stay. */
    number_of_file[20] = number_of_file[21] = 6000;
    char about[64] = { 0 };
    va(20, MAP, PRT, 0x10000, 0x1000);
    ioctl(20, IOC(0xc1, sizeof out), &out);
    ioctl(21, IOC(0, sizeof about), about);
    number_of_file[20] = 6001;
    ioctl(20, IOC(0, sizeof about), about);
    CHECK(count(20, 2) == 0 && count(20, HANDED) == 0 && get(20, 1, 0)->a == 6001);
    CHECK(count(21, 2) == 1 && get(21, SHARED, 3) && get(21, 1, 0)->b == 1);
    own = first(21, HANDED)->key;
    CHECK(fcntl(own, F_GETFD) != -1);
    number_of_file[21] = 6002; /* now it is gone */
    ioctl(21, IOC(0, sizeof about), about);
    CHECK(count(21, 2) == 0 && count(21, HANDED) == 0 && fcntl(own, F_GETFD) == -1);

    /* A number that was given back can be another thread's before we hear of it. */
    meanwhile = share_3;
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(get(5, SHARED, 3) && count(5, HANDED) == 1);
    ioctl(5, IOC(0xc0, sizeof gone), gone);
    CHECK(!get(5, SHARED, 3) && count(5, HANDED) == 0);
    context_7(0);
    context = (struct context){ 2, 0, 7, 0 };
    meanwhile = context_7;
    ioctl(5, IOC(0x42, sizeof context), &context);
    CHECK(get(5, 4, 7) && get(5, 4, 7)->a == 512);
    ioctl(5, IOC(0x42, sizeof context), &context);
    CHECK(!get(5, 4, 7));

    /* What the kernel refuses is not noted, and the reason is passed on. */
    uint32_t before = head->count;
    struct va wrong = { .operation = MAP, .flags = PRT, .addr = 0x900000, .size = 0x1000 };
    fails = EINVAL;
    errno = 0;
    CHECK(ioctl(5, IOC(0x48, sizeof wrong), &wrong) == -1 && errno == EINVAL && head->count == before);
    fails = 0;
    /* Another driver's calls have the same numbers. */
    va(77, MAP, PRT, 0x10000, 0x1000);
    CHECK(head->count == before);

    /* The same file is asked for its version again, and then the number is a new file's. */
    char version[64] = { 0 };
    ioctl(5, IOC(0, sizeof version), version);
    CHECK(count(5, 2) == 1);
    number_of_file[5] = 9999;
    ioctl(5, IOC(0, sizeof version), version);
    CHECK(count(5, 2) == 0 && count(5, 3) == 0 && count(5, SHARED) == 0 && get(5, 1, 0)->a == 9999 && get(5, 1, 0)->b == 0 && get(6, 1, 0));

    /* Limits of waits on a clock that is ahead, or behind. */
    struct timeline wait = { .limit = 1000000 };
    struct idle idle = { 1, 0, 1000000 };
#define SEEN(it, number, want) (it.limit = want, ioctl(5, IOC(number, sizeof it), &it), CHECK(it.limit == want), limit_seen)
    CHECK(SEEN(wait, 0xca, 1000000) == 1000000);
    head->ahead = 400000;
    CHECK(SEEN(wait, 0xca, 1000000) == 600000 && SEEN(idle, 0x47, 1000000) == 600000);
    CHECK(SEEN(wait, 0xca, 1000) == 1 && SEEN(wait, 0xca, 0) == 0);
    CHECK(SEEN(wait, 0xca, INT64_MAX) == INT64_MAX && SEEN(idle, 0x47, -1) == -1);
    head->ahead = -400000;
    CHECK(SEEN(wait, 0xca, 1000000) == 1400000 && SEEN(idle, 0x47, INT64_MAX - 5) == INT64_MAX);
    head->ahead = 0;

    /* Many threads at once. */
    pthread_t threads[THREADS];
    for (uintptr_t i = 0; i < THREADS; i++) pthread_create(&threads[i], 0, work, (void *)i);
    for (int i = 0; i < THREADS; i++) pthread_join(threads[i], 0);
    static char seen[THREADS][PAGES];
    int noted = 0;
    for (uint32_t i = 0; i < head->count; i++) {
        const struct note *it = &head->all[i];
        if (i) CHECK(it[-1].who < it->who || (it[-1].who == it->who && it[-1].key < it->key));
        if ((uint32_t)it->who != 2 || it->key < 0xffff800100000000ull) continue;
        uint64_t me = (it->key - 0xffff800100000000ull) >> 32, at = (uint32_t)it->key / PAGE;
        CHECK(it->who >> 32 == 100 + me % 3);
        for (uint64_t page = 0; page < it->a / PAGE; page++) CHECK(!seen[me][at + page]++);
        noted++;
    }
    CHECK(!memcmp(seen, pages, sizeof pages) && !head->busy && !head->broken);

    /* No room for all is said. */
    for (uint64_t i = 0; i <= head->most; i++) va(9, MAP, PRT, i << 16, 4096);
    CHECK(head->broken && head->count == head->most);
    printf("card notes: good (%d ranges after %d threads)\n", noted, THREADS);
    return 0;
}
#endif
