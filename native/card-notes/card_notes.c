/*
 * Loaded into a game from its start (LD_PRELOAD), it notes what the program has asked
 * of an AMD card and the kernel tells nobody later:
 *
 *   - ranges of the card's addresses without memory (sparse resources)
 *   - memory of the program's own that it has lent to the card
 *   - contexts with a priority
 *   - which syncobjs it has handed out or taken in as descriptors, and which of its
 *     numbers are the same syncobj. A window's pictures come with four numbers each
 *     for two syncobjs, and the desktop has those too while there is a window.
 *
 * Whoever keeps the game over a restart reads this from outside, while the game stands
 * still (crates/ferestre-vram/src/notes.rs), and makes the same again.
 *
 * It also keeps the time limits of waits right. The driver measures them on the
 * computer's clock, while a game that came back has a clock of its own (a time
 * namespace), which `ahead` says how far to correct.
 *
 * All is in the program's own memory, so it is saved and comes back with it. Each
 * descriptor has its own notes, as its number stays the same. The addresses are the
 * open card file's, so what changes there by one descriptor changes the notes of all
 * that are the same file.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

/* notes.rs has the same. */
enum kind { FILE_OF = 1, EMPTY, LENT, PRIORITY, SHARED, HANDED };
struct note {
    uint64_t who; /* descriptor << 32 | kind */
    uint64_t key, a, b;
};
/* FILE_OF   0, the kernel's number of the card file, whether it has mapped anything
 * EMPTY     address, size
 * LENT      handle, address, size << 8 | flags
 * PRIORITY  context, priority
 * SHARED    handle, which syncobj, whether it may be another program's too
 * HANDED    a descriptor of our own for such a syncobj, which syncobj. A program may close or
 *           copy its own ones, and the kernel says only of two whether they are the same.
 *           It is one below 0 if there was none left for us.                          */
enum { MOST = 1 << 16, VERSION = 2 };
static struct note all[MOST];
struct head {
    char mark[16];
    uint32_t version, most;
    struct note *all;
    uint32_t count;
    /* There was no room for all. */
    uint32_t broken;
    /* Threads between the kernel's answer and its note. */
    _Atomic uint32_t busy;
    uint32_t pad;
    /* The program's clock minus the computer's, in nanoseconds. Set from outside. */
    _Atomic int64_t ahead;
};
__attribute__((used, aligned(16), section(".data"))) static struct head head = {
    "ferestre notes\n", VERSION, MOST, all, 0, 0, 0, 0, 0,
};
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

typedef int (*ioctl_fn)(int, unsigned long, void *);
static _Atomic(ioctl_fn) next;

static int pass(int fd, unsigned long request, void *argument)
{
    ioctl_fn to = atomic_load_explicit(&next, memory_order_relaxed);
    if (!to) {
        to = (ioctl_fn)dlsym(RTLD_NEXT, "ioctl");
        atomic_store_explicit(&next, to, memory_order_relaxed);
    }
    return to(fd, request, argument);
}

/* The first note that is not before this. They are in order. */
static uint32_t place(uint64_t who, uint64_t key)
{
    uint32_t low = 0, high = head.count;
    while (low < high) {
        uint32_t middle = low + (high - low) / 2;
        const struct note *it = &all[middle];
        if (it->who < who || (it->who == who && it->key < key))
            low = middle + 1;
        else
            high = middle;
    }
    return low;
}

static struct note *find(uint64_t who, uint64_t key)
{
    uint32_t at = place(who, key);
    return at < head.count && all[at].who == who && all[at].key == key ? &all[at] : NULL;
}

static void drop(uint32_t from, uint32_t to)
{
    memmove(all + from, all + to, (head.count - to) * sizeof *all);
    head.count -= to - from;
}

static void put(uint64_t who, uint64_t key, uint64_t a, uint64_t b)
{
    uint32_t at = place(who, key);
    if (at == head.count || all[at].who != who || all[at].key != key) {
        if (head.count == MOST) {
            head.broken = 1;
            return;
        }
        memmove(all + at + 1, all + at, (head.count - at) * sizeof *all);
        head.count++;
    }
    all[at] = (struct note){ who, key, a, b };
}

static void forget(uint64_t who, uint64_t key)
{
    uint32_t at = place(who, key);
    if (at < head.count && all[at].who == who && all[at].key == key)
        drop(at, at + 1);
}

/* The range that `addr` is in or after, or the next one. */
static uint32_t range_at(uint64_t who, uint64_t addr)
{
    uint32_t at = place(who, addr);
    if (at && all[at - 1].who == who && all[at - 1].key + all[at - 1].a > addr)
        at--;
    return at;
}

static void has_memory(uint64_t who, uint64_t addr, uint64_t size)
{
    uint64_t end = addr + size;
    for (uint32_t at = range_at(who, addr); at < head.count && all[at].who == who && all[at].key < end;) {
        uint64_t from = all[at].key, to = from + all[at].a;
        if (from < addr)
            all[at++].a = addr - from;
        else
            drop(at, at + 1);
        if (to > end) {
            put(who, end, to - end, 0);
            return;
        }
    }
}

/* The kernel's number for an open file of an AMD card, or 0. */
static uint64_t file_number(int fd)
{
    char path[64], text[4096];
    snprintf(path, sizeof path, "/proc/self/fdinfo/%d", fd);
    int info = open(path, O_RDONLY | O_CLOEXEC);
    size_t size = 0;
    ssize_t got;
    if (info < 0)
        return 0;
    while (size < sizeof text - 1 && (got = read(info, text + size, sizeof text - 1 - size)) > 0)
        size += got;
    close(info);
    text[size] = 0;
    const char *driver = strstr(text, "drm-driver:"), *number = strstr(text, "drm-client-id:");
    if (!driver || !number)
        return 0;
    driver += 11 + strspn(driver + 11, " \t");
    return strncmp(driver, "amdgpu\n", 7) ? 0 : strtoull(number + 14, NULL, 10);
}

static uint64_t who(int fd, enum kind kind)
{
    return (uint64_t)(uint32_t)fd << 32 | kind;
}

/* The next note of this kind of the card file that `fd` is, by whatever descriptor, from
 * place `at`. Numbers of syncobjs belong to the file. */
static struct note *next_of(int fd, enum kind kind, uint32_t *at)
{
    const struct note *own = find(who(fd, FILE_OF), 0);
    while (own && *at < head.count) {
        struct note *it = &all[*at];
        int other = it->who >> 32;
        if ((uint32_t)it->who == kind) {
            const struct note *file = find(who(other, FILE_OF), 0);
            if (file && file->a == own->a) {
                ++*at;
                return it;
            }
        }
        /* To this kind of the same descriptor, or to the next descriptor. */
        *at = place((uint32_t)it->who < kind ? who(other, kind) : who(other + 1, 0), 0);
    }
    return NULL;
}

/* The next descriptor after `last` that is the same card file as `fd`, or -1. */
static int next_descriptor(int fd, int last)
{
    const struct note *own = find(who(fd, FILE_OF), 0);
    for (uint32_t at; own && (at = place(who(last + 1, 0), 0)) < head.count;) {
        last = all[at].who >> 32;
        const struct note *file = find(who(last, FILE_OF), 0);
        if (file && file->a == own->a)
            return last;
    }
    return -1;
}

/* This is no empty range any more, whichever descriptor it was made by. */
static void file_has_memory(int fd, uint64_t addr, uint64_t size)
{
    for (int it = -1; (it = next_descriptor(fd, it)) >= 0;)
        has_memory(who(it, EMPTY), addr, size);
}

static void file_is_empty(int fd, uint64_t addr, uint64_t size)
{
    for (int it = -1; (it = next_descriptor(fd, it)) >= 0;) {
        uint32_t at = range_at(who(it, EMPTY), addr);
        if (at < head.count && all[at].who == who(it, EMPTY) && all[at].key <= addr && addr + size <= all[at].key + all[at].a)
            return;
    }
    file_has_memory(fd, addr, size);
    put(who(fd, EMPTY), addr, size, 0);
}

static uint64_t syncobjs; /* numbers for them that we gave */

/* The note of syncobj `handle`, which gets one if it has none. */
static struct note *shared(int fd, uint32_t handle)
{
    uint32_t at = 0;
    for (struct note *it; (it = next_of(fd, SHARED, &at));)
        if (it->key == handle)
            return it;
    put(who(fd, SHARED), handle, ++syncobjs, 0);
    return find(who(fd, SHARED), handle);
}

/* The program has made `made` out of syncobj `handle`. One that does so all the time would use up
 * its descriptors by ours: after some we have none. It is then kept only while those are closed. */
static void hand_out(int fd, uint32_t handle, int made)
{
    enum { ENOUGH = 16 };
    struct note *it = shared(fd, handle);
    uint32_t at = 0;
    int have = 0;
    for (const struct note *own; it && (own = next_of(fd, HANDED, &at));)
        have += own->a == it->a;
    if (have >= ENOUGH)
        return;
    /* Not among the numbers that a program looks at with select(). */
    int own = fcntl(made, F_DUPFD_CLOEXEC, 1024);
    if (own < 0)
        own = fcntl(made, F_DUPFD_CLOEXEC, 0);
    if (it)
        put(who(fd, HANDED), own < 0 ? (uint64_t)-(int64_t)++syncobjs : (uint64_t)own, it->a, 0);
}

/* It has taken in what descriptor `from` is, as syncobj `handle`. */
static void take_in(int fd, uint32_t handle, int from)
{
    uint32_t at = 0;
    long me = getpid();
    for (struct note *it; (it = next_of(fd, HANDED, &at));)
        if ((int64_t)it->key >= 0 && !syscall(SYS_kcmp, me, me, 0 /* KCMP_FILE */, (long)it->key, (long)from)) {
            put(who(fd, SHARED), handle, it->a, 0);
            return;
        }
    put(who(fd, SHARED), handle, ++syncobjs, 1);
}

static void close_own(const struct note *it)
{
    char path[64], name[64] = { 0 };
    snprintf(path, sizeof path, "/proc/self/fd/%d", (int)it->key);
    /* Unless the program has closed all that it did not know, and has it for something else. */
    if ((int64_t)it->key >= 0 && readlink(path, name, sizeof name - 1) > 0 && strstr(name, "syncobj"))
        syscall(SYS_close, (int)it->key);
}

/* Syncobj `handle` goes. With its last number go our own descriptors for it. */
static void let_go(int fd, uint32_t handle)
{
    uint32_t at = 0;
    struct note *it;
    while ((it = next_of(fd, SHARED, &at)) && it->key != handle);
    if (!it)
        return;
    uint64_t which = it->a;
    drop(it - all, it - all + 1);
    at = 0;
    while ((it = next_of(fd, SHARED, &at)))
        if (it->a == which)
            return;
    at = 0;
    while ((it = next_of(fd, HANDED, &at)))
        if (it->a == which) {
            close_own(it);
            at = it - all;
            drop(at, at + 1);
        }
}

/* The card file that `fd` was can be open as another descriptor yet, which gets its notes then. */
static void leave_to_other(int fd)
{
    const struct note *was = find(who(fd, FILE_OF), 0);
    struct note *file = NULL;
    for (uint32_t at = 0; at < head.count && !file; at = place(who((int)(all[at].who >> 32) + 1, 0), 0)) {
        int other = all[at].who >> 32;
        struct note *it = other == fd ? NULL : find(who(other, FILE_OF), 0);
        if (it && it->a == was->a)
            file = it;
    }
    if (!file)
        return;
    uint64_t other = file->who - FILE_OF;
    file->b |= was->b;
    for (uint32_t at; (at = place(who(fd, FILE_OF + 1), 0)) < head.count && all[at].who >> 32 == (uint32_t)fd;) {
        struct note one = all[at];
        drop(at, at + 1);
        put(other | (uint32_t)one.who, one.key, one.a, one.b);
    }
}

/* Whether `fd` is a card file of its own right; notes of an earlier one with this number go. */
static int is_card(int fd, int again)
{
    const struct note *it = find(who(fd, FILE_OF), 0);
    if (it && !again)
        return 1;
    uint64_t number = file_number(fd);
    if (it && it->a == number)
        return 1;
    if (it)
        leave_to_other(fd);
    for (uint32_t at = place(who(fd, HANDED), 0); at < head.count && all[at].who == who(fd, HANDED); at++)
        close_own(&all[at]);
    drop(place(who(fd, FILE_OF), 0), place(who(fd + 1, FILE_OF), 0));
    if (number)
        put(who(fd, FILE_OF), 0, number, 0);
    return number != 0;
}

/* The numbers and layouts are the kernel's (drm.h, amdgpu_drm.h). */
enum {
    VERSION_OF_DRIVER = 0x00, SYNCOBJ_DESTROY = 0xc0, SYNCOBJ_TO_FD = 0xc1, SYNCOBJ_FROM_FD = 0xc2,
    SYNCOBJ_WAIT = 0xc3, SYNCOBJ_TIMELINE_WAIT = 0xca,
    CTX = 0x42, INFO = 0x45, GEM_WAIT_IDLE = 0x47, GEM_VA = 0x48, WAIT_CS = 0x49, GEM_USERPTR = 0x51, WAIT_FENCES = 0x52,
};
struct va { uint32_t handle, pad, operation, flags; uint64_t addr, offset, size; };
struct lent { uint64_t addr, size; uint32_t flags, handle; };
struct context { uint32_t operation, flags, id; int32_t priority; };
struct about { uint64_t to; uint32_t size, query; };
struct sync_fd { uint32_t handle, flags; int32_t fd; uint32_t pad; };

/* A wait with a limit, which is `at` bytes into the argument, on the program's clock. */
static int wait_until(int fd, unsigned long request, void *argument, size_t at)
{
    int64_t *limit = (int64_t *)((char *)argument + at), was = *limit, ahead = atomic_load(&head.ahead), now;
    /* 0 only looks, and the largest and all below 0 wait for ever. */
    if (ahead && was > 0 && was != INT64_MAX)
        *limit = __builtin_sub_overflow(was, ahead, &now) ? INT64_MAX : now < 1 ? 1 : now;
    int done = pass(fd, request, argument), error = errno;
    /* The caller may ask with the same once more. Whoever brings the game back also
     * corrects it for a thread that waits in here. */
    if (*limit != was)
        *limit = was;
    errno = error;
    return done;
}

__attribute__((visibility("default"))) int ioctl(int fd, unsigned long request, ...)
{
    va_list list;
    va_start(list, request);
    void *argument = va_arg(list, void *);
    va_end(list);
    if ((request >> 8 & 0xff) != 'd')
        return pass(fd, request, argument);
    /* The size has grown now and then, and Mesa names another direction than the kernel. */
    size_t size = request >> 16 & 0x3fff;
    union {
        struct va va;
        struct lent lent;
        struct context context;
        struct about about;
        struct sync_fd sync;
    } asked = { 0 };
    size_t needed;
    switch (request & 0xff) {
    case SYNCOBJ_WAIT:
    case GEM_WAIT_IDLE:
    case WAIT_CS:
        return size < 16 ? pass(fd, request, argument) : wait_until(fd, request, argument, 8);
    case SYNCOBJ_TIMELINE_WAIT:
    case WAIT_FENCES:
        return size < 24 ? pass(fd, request, argument) : wait_until(fd, request, argument, 16);
    case VERSION_OF_DRIVER: needed = 0; break;
    case SYNCOBJ_DESTROY: needed = 4; break;
    case GEM_VA: needed = sizeof asked.va; break;
    case GEM_USERPTR: needed = sizeof asked.lent; break;
    case CTX: needed = sizeof asked.context; break;
    case INFO: needed = sizeof asked.about; break;
    case SYNCOBJ_TO_FD:
    case SYNCOBJ_FROM_FD: needed = sizeof asked.sync; break;
    default: return pass(fd, request, argument);
    }
    if (size < needed)
        return pass(fd, request, argument);
    memcpy(&asked, argument, needed);
    /* What Mesa asks first of a card file that it has just opened. */
    int is_first = (request & 0xff) == VERSION_OF_DRIVER ||
                   ((request & 0xff) == INFO && (asked.about.query == 0 || asked.about.query == 0x16));
    if ((request & 0xff) == INFO && !is_first)
        return pass(fd, request, argument);

    atomic_fetch_add(&head.busy, 1);
    /* As soon as the kernel has a number back, another thread can get it and have it
     * noted. So what is noted of the old one goes before. */
    int gives_back = (request & 0xff) == SYNCOBJ_DESTROY || ((request & 0xff) == CTX && asked.context.operation == 2);
    if (gives_back) {
        pthread_mutex_lock(&lock);
        if (is_card(fd, 0)) {
            if ((request & 0xff) == CTX)
                forget(who(fd, PRIORITY), asked.context.id);
            else
                let_go(fd, asked.sync.handle);
        }
        pthread_mutex_unlock(&lock);
    }
    int done = pass(fd, request, argument), error = errno;
    if (!done && !gives_back) {
        pthread_mutex_lock(&lock);
        switch (is_card(fd, is_first) ? request & 0xff : INFO) {
        case GEM_VA: {
            const struct va *it = &asked.va;
            enum { MAP = 1, UNMAP, CLEAR, REPLACE, PRT = 1 << 4 };
            find(who(fd, FILE_OF), 0)->b = 1;
            if (it->flags & PRT && (it->operation == MAP || it->operation == REPLACE))
                file_is_empty(fd, it->addr, it->size);
            else if (it->operation == CLEAR || (it->operation == UNMAP && it->flags & PRT))
                file_has_memory(fd, it->addr, it->size);
            break;
        }
        case GEM_USERPTR:
            put(who(fd, LENT), ((struct lent *)argument)->handle, asked.lent.addr,
                asked.lent.size << 8 | (asked.lent.flags & 0xff));
            break;
        case CTX:
            if (asked.context.operation == 1 && asked.context.priority)
                put(who(fd, PRIORITY), *(uint32_t *)argument, (uint64_t)(int64_t)asked.context.priority, 0);
            break;
        /* Not for a file with only what it waits for now. */
        case SYNCOBJ_TO_FD:
            if (!(asked.sync.flags & 1))
                hand_out(fd, asked.sync.handle, ((struct sync_fd *)argument)->fd);
            break;
        case SYNCOBJ_FROM_FD:
            if (!(asked.sync.flags & 1))
                take_in(fd, ((struct sync_fd *)argument)->handle, asked.sync.fd);
            break;
        }
        pthread_mutex_unlock(&lock);
    }
    atomic_fetch_sub(&head.busy, 1);
    errno = error;
    return done;
}
