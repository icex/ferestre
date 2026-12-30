// A stand-in for the amdgpu driver, for tests/suspend_linux.py where there is no AMD card. It
// keeps to what Linux 7.4 does where crates/ferestre-vram depends on it: numbers are given out
// lowest first, an address is mapped once, a buffer is there for as long as anybody has it, and
// its memory is gone after that. It copies on the processor, at once. What a real card does with
// caches, packed pictures or work that takes its time it cannot show.
//
// It refuses what the kernel refuses (read in Linux 7.4: drm_gem.c, ttm_bo_vm.c, amdgpu_gem.c, amdgpu_vm.c):
// - a buffer is mapped only from its start, never past its end, never as a private copy, and only through a
//   device that has it. A piece from its middle comes from a mapping that was taken apart, or moved with mremap
// - addresses of the card have a hole, and reserved ends; work can use only the buffers that it names
// - nothing is mapped where something is, also where that is an area without a buffer (sparse resources), which no buffer's
//   list has. Whoever replaces or clears what is there takes it apart. The mover may do neither with a game, nor touch
//   such areas: that is refused here
// It is stricter with the memory of a buffer that all have closed while it is still mapped: that is gone here, and stays
// with the kernel. What it cannot do: the kernel never makes one mapping of two pieces, and leaves
// a hole where it refuses to put a buffer in the place of something else.
//
//   vram_no_card.so   loaded into the programs (LD_PRELOAD): sends each call for the card on
//                     NO_CARD_DISK=fails or =hangs: a disk that takes files only through the page cache, and
//                     whose writes fail, or do not end, once they have to be there
//   vram_no_card      the driver, one process, as a call must not be cut in two when a program
//                     is stopped
//
// The card is an ordinary file that holds all buffers, /dev/dri/renderD128, so this is only for a
// container. A program finds it under any name by its size. An open one is known by its position,
// which descriptors share, as they do an open card.
#define _GNU_SOURCE
#include <drm/amdgpu_drm.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/ptrace.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/user.h>
#include <unistd.h>
#define NODE "/dev/dri/renderD128"
#define FIRST "/dev/dri/card0"          /* the same card, which only says what it is there */
#define ALL (1ull << 40)
#define DMABUF "no-card-dmabuf"
#define PAGE 4096ul
#define MAGIC 0x6361726420627566ull
/* On the page before each buffer: how long it is, and the devices that have it, each as often as it does. */
enum { HOLDERS = (4096 - 24) / 4 };
struct head { uint64_t magic, size; uint32_t is_closed, count, holder[HOLDERS]; };
struct ask { int pid, fd; unsigned long request; uint64_t argument; };
struct answer { int error; uint32_t store; uint64_t client, count, vram, gtt; };

#ifndef DRIVER
static int ask(int pid, int fd, unsigned long request, void *argument, struct answer *answer) {
    struct sockaddr_un to = {.sun_family = AF_UNIX};
    // Abstract, as a sandbox may have no file for it. It needs the same network then.
    memcpy(to.sun_path, "\0ferestre-no-card", 17);
    struct ask it = {pid, fd, request, (uintptr_t)argument};
    int line = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    int there, error;
    while ((there = connect(line, (void *)&to, sizeof to.sun_family + 17)) && errno == EINTR) {}
    error = there ? errno : 0;
    ssize_t sent, done;
    while ((sent = send(line, &it, sizeof it, MSG_NOSIGNAL)) < 0 && errno == EINTR) {}
    while ((done = recv(line, answer, sizeof *answer, 0)) < 0 && errno == EINTR) {}
    if (done != sizeof *answer) dprintf(2, "no answer from the stand-in: socket %d, connect %d, sent %zd, got %zd: %m\n", line, error, sent, done);
    close(line);
    return done == sizeof *answer ? 0 : -1;
}
static int is_card(const char *path) {
    struct stat it;
    return !stat(path, &it) && S_ISREG(it.st_mode) && it.st_size == (off_t)ALL;
}
int ioctl(int fd, unsigned long request, ...) {
    va_list list;
    va_start(list, request);
    void *argument = va_arg(list, void *);
    va_end(list);
    char path[64];
    snprintf(path, sizeof path, "/proc/self/fd/%d", fd);
    if ((request >> 8 & 0xff) != 'd' || !is_card(path)) return syscall(SYS_ioctl, fd, request, argument);
    struct answer answer;
    if (ask(0, fd, request, argument, &answer)) return errno = EIO, -1;
    if (answer.error) return errno = answer.error, -1;
    if (request == DRM_IOCTL_PRIME_HANDLE_TO_FD) {
        // Its name tells how many have it, and its content which one it is.
        char name[64];
        snprintf(name, sizeof name, DMABUF "-%d-%u", (int)answer.count, answer.store);
        int buffer = memfd_create(name, MFD_CLOEXEC);
        if (write(buffer, &answer.store, 4) != 4) abort();
        ((struct drm_prime_handle *)argument)->fd = buffer;
    }
    return 0;
}
/* What the kernel says to mapping `size` bytes of the card `file` from `offset`, asked by device `client`. */
static int may_map(int file, uint32_t client, uint64_t size, int access, int flags, uint64_t offset) {
    struct head it;
    if (offset % PAGE || offset < PAGE || pread(file, &it, sizeof it, offset - PAGE) != sizeof it || it.magic != MAGIC ||
        (size + PAGE - 1) / PAGE * PAGE > it.size) return EINVAL;
    uint32_t i = 0;
    while (i < it.count && it.holder[i] != client) i++;
    if (!client || i == it.count) return EACCES;
    if (it.is_closed) return EPERM;
    return (flags & MAP_TYPE) == MAP_PRIVATE && access ? EINVAL : 0;
}
#define MMAP(name) void *name(void *at, size_t size, int access, int flags, int fd, off_t offset) { \
    char path[64]; int error; \
    snprintf(path, sizeof path, "/proc/self/fd/%d", fd); \
    if (fd >= 0 && !(flags & MAP_ANONYMOUS) && is_card(path) && \
        (error = may_map(fd, lseek(fd, 0, SEEK_CUR), size, access, flags, offset))) return errno = error, MAP_FAILED; \
    return (void *)syscall(SYS_mmap, at, size, access, flags, fd, offset); }
MMAP(mmap)
MMAP(mmap64)

/* The mover has another program make calls, which do not come by here: they are looked at as it writes them there. One
 * that the kernel would refuse gets an offset that it does refuse. */
struct device { int fd, file; uint32_t client; };
static struct device device_of(int pid, int fd) {
    struct device it = {fd, -1, 0};
    char path[64], line[128];
    snprintf(path, sizeof path, "/proc/%d/fd/%d", pid, fd);
    if (!is_card(path)) return it;
    it.file = syscall(SYS_openat, AT_FDCWD, NODE, O_RDONLY | O_CLOEXEC);
    snprintf(path, sizeof path, "/proc/%d/fdinfo/%d", pid, fd);
    FILE *info = fopen(path, "r");
    while (info && fgets(line, sizeof line, info)) if (sscanf(line, "pos: %u", &it.client) == 1) break;
    if (info) fclose(info);
    return it;
}
static void look_at_call(int pid, uint64_t number, uint64_t *with, struct device *last) {
    if (number == SYS_mremap && with[1] < with[2]) with[0] |= 1;    /* none grows */
    if (number != SYS_mmap || with[3] & MAP_ANONYMOUS) return;
    if (last->fd != (int)with[4]) {
        if (last->file >= 0) close(last->file);
        *last = device_of(pid, with[4]);
    }
    if (last->file >= 0 && may_map(last->file, last->client, with[1], with[2], with[3], with[5])) with[5] |= 1;
}
ssize_t process_vm_writev(pid_t pid, const struct iovec *from, unsigned long count, const struct iovec *to, unsigned long many,
                          unsigned long flags) {
    /* As in crates/ferestre-vram/src/trace.rs: a list of eight words each, the number, what must come out, and six more. */
    uint64_t *list = NULL;
    struct iovec changed = *from;
    size_t calls = count == 1 && from->iov_len % 64 == 0 ? from->iov_len / 64 : 0;
    for (size_t i = 0; i < calls; i++) {
        const uint64_t *it = (uint64_t *)from->iov_base + i * 8;
        if (it[0] != SYS_mmap && it[0] != SYS_mremap && it[0] != SYS_madvise) { calls = 0; break; }
    }
    if (calls) {
        list = malloc(from->iov_len);
        memcpy(list, from->iov_base, from->iov_len);
        struct device last = {-1, -1, 0};
        for (size_t i = 0; i < calls; i++) look_at_call(pid, list[i * 8], list + i * 8 + 2, &last);
        if (last.file >= 0) close(last.file);
        changed.iov_base = list;
    }
    ssize_t done = syscall(SYS_process_vm_writev, pid, calls ? &changed : from, count, to, many, flags);
    int error = errno;
    free(list);
    errno = error;
    return done;
}
long ptrace(enum __ptrace_request request, ...) {
    va_list list;
    va_start(list, request);
    int pid = va_arg(list, int);
    void *at = va_arg(list, void *), *data = va_arg(list, void *);
    va_end(list);
    struct user_regs_struct now;
    if (request == PTRACE_SETREGS && ((struct user_regs_struct *)data)->rax == SYS_mmap) {
        now = *(struct user_regs_struct *)data;
        uint64_t with[] = {now.rdi, now.rsi, now.rdx, now.r10, now.r8, now.r9};
        struct device last = {-1, -1, 0};
        look_at_call(pid, SYS_mmap, with, &last);
        if (last.file >= 0) close(last.file);
        now.r9 = with[5];
        data = &now;
    }
    return syscall(SYS_ptrace, request, pid, at, data);
}
static int open_info(const char *path) {
    char who[32], link[96], name[128] = "", text[2048];
    int fd;
    if (sscanf(path, "/proc/%31[^/]/fdinfo/%d", who, &fd) != 2) return -1;
    snprintf(link, sizeof link, "/proc/%s/fd/%d", who, fd);
    char *count = readlink(link, name, sizeof name - 1) > 0 ? strstr(name, DMABUF "-") : NULL;
    int size, held;
    unsigned store;
    if (count && sscanf(count + sizeof DMABUF, "%d-%u", &held, &store) == 2)
        size = snprintf(text, sizeof text, "pos:\t0\nflags:\t02000002\nmnt_id:\t16\nino:\t%u\nsize:\t0\ncount:\t%d\nexp_name:\tdrm\n", store + 1, held);
    else {
        struct answer it;
        if (!is_card(link) || ask(strcmp(who, "self") ? atoi(who) : 0, fd, 0, 0, &it)) return -1;
        size = snprintf(text, sizeof text, "drm-driver:\tamdgpu\ndrm-client-id:\t%lu\ndrm-pdev:\t0000:03:00.0\n"
                        "drm-total-vram:\t%lu KiB\ndrm-resident-vram:\t%lu KiB\ndrm-total-gtt:\t%lu KiB\n"
                        "amd-requested-vram:\t%lu KiB\ndrm-engine-gfx:\t5 ns\n",
                        it.client, it.vram >> 10, it.vram >> 10, it.gtt >> 10, it.vram >> 10);
    }
    int fake = memfd_create("fdinfo", MFD_CLOEXEC);
    if (write(fake, text, size) != size) abort();
    lseek(fake, 0, SEEK_SET);
    return fake;
}
#define OPEN(name) int name(const char *path, int flags, ...) { \
    va_list list; va_start(list, flags); int mode = va_arg(list, int); va_end(list); \
    int fake = strncmp(path, "/proc/", 6) ? -1 : open_info(path); \
    if (flags & O_DIRECT && getenv("NO_CARD_DISK")) return errno = EINVAL, -1; \
    return fake >= 0 ? fake : (int)syscall(SYS_openat, AT_FDCWD, path, flags, mode); }
OPEN(open)
OPEN(open64)
int fdatasync(int fd) {
    const char *disk = getenv("NO_CARD_DISK");
    if (disk && !strcmp(disk, "hangs")) sleep(3600);
    return disk ? errno = EIO, -1 : (int)syscall(SYS_fdatasync, fd);
}

#else
static char *memory;                    // of all buffers
static int file, pid, is_mover, is_first;
static uint64_t fresh = 1 << 20;        // never given out twice

struct store { int has; uint64_t at, size; };
struct bo { int is, lent; uint32_t store, named; uint64_t size, align, domains, flags; struct drm_amdgpu_gem_metadata meta; };
struct map { uint64_t addr, size, offset; uint32_t bo, flags; };
enum { STORES = 1 << 20, BOS = 1 << 16, MAPS = 1 << 17, CLIENTS = 1 << 16 };
struct client { struct bo bo[BOS]; struct map map[MAPS]; int maps, contexts, owner; };
static struct store stores[STORES];
static uint32_t count_stores;
static struct client *clients[CLIENTS], *c;
static int count_clients;
static uint32_t us, work;               // the number of `c`, and of what it has the card do
/* Addresses of the card: 48 bits, of which the upper half is written with all bits above set. */
#define HOLE 0x800000000000ull
#define BITS 0xffffffffffffull
#define TOP (BITS + 1 - (4ull << 20) - 65536)
/* Of a kernel newer than the header, perhaps. */
#define SETTABLE 0x1f6cfull
#define PRT_FLAGS (AMDGPU_VM_DELAY_UPDATE | AMDGPU_VM_PAGE_PRT)
#define ALL_VM_FLAGS (AMDGPU_VM_DELAY_UPDATE | AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE | AMDGPU_VM_PAGE_EXECUTABLE | \
                      AMDGPU_VM_MTYPE_MASK | 1 << 9)

static int get(void *to, uint64_t from, size_t size) {
    struct iovec a = {to, size}, b = {(void *)from, size};
    return process_vm_readv(pid, &a, 1, &b, 1, 0) == (ssize_t)size ? 0 : EFAULT;
}
static int put(uint64_t to, const void *from, size_t size) {
    struct iovec a = {(void *)from, size}, b = {(void *)to, size};
    return process_vm_writev(pid, &a, 1, &b, 1, 0) == (ssize_t)size ? 0 : EFAULT;
}
static uint32_t *load(uint64_t addr, uint64_t *left, uint32_t access, int *lent) {
    addr &= BITS;
    for (int i = 0; i < c->maps; i++) {
        struct map *it = &c->map[i];
        if (addr < it->addr || addr >= it->addr + it->size) continue;
        if (it->flags & AMDGPU_VM_PAGE_PRT) {   // reads give zeros, writes go nowhere
            static uint32_t zeros[1 << 18], nowhere[1 << 18];
            if (access == AMDGPU_VM_PAGE_EXECUTABLE) return 0;
            *lent = 0;
            *left = it->addr + it->size - addr;
            if (*left > sizeof zeros - addr % 4096) *left = sizeof zeros - addr % 4096;
            return (void *)((char *)(access == AMDGPU_VM_PAGE_READABLE ? zeros : nowhere) + addr % 4096);
        }
        struct bo *bo = &c->bo[it->bo];
        *left = it->addr + it->size - addr;
        *lent = bo->lent;
        // One that the work has not named may be anywhere by then.
        if (~it->flags & access || (bo->named != work && !(bo->flags & AMDGPU_GEM_CREATE_VM_ALWAYS_VALID))) return 0;
        return (void *)((bo->lent ? (char *)0 : memory) + (bo->lent ? bo->align : stores[bo->store].at) + it->offset + (addr - it->addr));
    }
    return 0;
}
static int copy(uint64_t from, uint64_t to, uint64_t size) {
    static char block[1 << 20];
    while (size) {
        uint64_t some, more;
        int lent;
        void *here = load(from, &some, AMDGPU_VM_PAGE_READABLE, &lent);
        if (!here) return EFAULT;
        uint64_t now = size < some ? size : some;
        if (now > sizeof block) now = sizeof block;
        if (lent) { if (get(block, (uintptr_t)here, now)) return EFAULT; }
        else memcpy(block, here, now);
        for (uint64_t done = 0; done < now;) {
            here = load(to + done, &more, AMDGPU_VM_PAGE_WRITEABLE, &lent);
            if (!here) return EFAULT;
            uint64_t part = now - done < more ? now - done : more;
            if (lent) { if (put((uintptr_t)here, block + done, part)) return EFAULT; }
            else memcpy(here, block + done, part);
            done += part;
        }
        from += now, to += now, size -= now;
    }
    return 0;
}
static int commands(uint64_t addr, uint32_t bytes) {
    static uint32_t words[65536 + 8];
    uint32_t size = bytes / 4;
    if (size > 65536 || bytes % 4) return EINVAL;
    for (uint32_t i = 0; i < size;) {
        uint64_t left;
        int lent;
        uint32_t *here = load(addr + i * 4ull, &left, AMDGPU_VM_PAGE_EXECUTABLE, &lent);
        if (!here) return EFAULT;
        uint32_t some = left / 4 < size - i ? left / 4 : size - i;
        memcpy(words + i, here, some * 4);
        i += some;
    }
    for (uint32_t i = 0; i < size;) {
        uint32_t *it = words + i;
        if (!*it) { i++; continue; }
        if ((*it & 0xffff) != 1) return EINVAL;
        int error = copy(it[3] | (uint64_t)it[4] << 32, it[5] | (uint64_t)it[6] << 32, it[1] + 1ull);
        if (error) return error;
        i += *it >> 19 & 1 ? 8 : 7;
    }
    return 0;
}
#define HEAD(store) ((struct head *)(memory + stores[store].at - PAGE))
static void leave(uint32_t store, uint32_t client) {
    struct head *head = HEAD(store);
    for (uint32_t i = 0; i < head->count; i++) if (head->holder[i] == client) {
        head->holder[i] = head->holder[--head->count];
        break;
    }
    // Whoever still has it mapped finds nothing there.
    if (--stores[store].has == 0)
        fallocate(file, FALLOC_FL_PUNCH_HOLE | FALLOC_FL_KEEP_SIZE, stores[store].at - PAGE, stores[store].size + PAGE);
}
static void hold(uint32_t store) {
    struct head *head = HEAD(store);
    stores[store].has++;
    if (head->count < HOLDERS) head->holder[head->count++] = us;
}
/* What programs that have ended had. */
static void clean(void) {
    for (int i = 1; i <= count_clients; i++) if (clients[i] && kill(clients[i]->owner, 0) && errno == ESRCH) {
        for (int j = 1; j < BOS; j++) if (clients[i]->bo[j].is && !clients[i]->bo[j].lent) {
            uint32_t store = clients[i]->bo[j].store;
            stores[store].has &= 0xffff;    // what it exported
            leave(store, i);
        }
        free(clients[i]);
        clients[i] = NULL;
    }
}
static int number_of(int fd) {
    int process = syscall(SYS_pidfd_open, pid, 0), own = syscall(SYS_pidfd_getfd, process, fd, 0);
    close(process);
    if (own < 0) return 0;
    struct stat it, first;
    is_first = !fstat(own, &it) && !stat(FIRST, &first) && it.st_ino == first.st_ino && it.st_dev == first.st_dev;
    long number = lseek(own, 0, SEEK_CUR);
    if (!number && count_clients + 1 < CLIENTS) {
        clean();
        clients[number = ++count_clients] = calloc(1, sizeof(struct client));
        clients[number]->owner = pid;
        lseek(own, number, SEEK_SET);
    }
    close(own);
    return number;
}
static int new_bo(struct bo it) {
    for (int i = 1; i < BOS; i++) if (!c->bo[i].is) { c->bo[i] = it; return i; }
    return 0;
}
#define BO(n) if ((n) >= BOS || !c->bo[n].is) return ENOENT; struct bo *bo = &c->bo[n]
static void unmap(int i) { c->map[i] = c->map[--c->maps]; }
/* Take everything out of a piece of the addresses, and leave what is on both sides of it. */
static int clear(uint64_t from, uint64_t size) {
    uint64_t end = from + size;
    if (c->maps + 2 > MAPS) return ENOMEM;
    for (int i = c->maps; i-- > 0;) {
        struct map it = c->map[i], after = it;
        if (it.addr >= end || it.addr + it.size <= from) continue;
        unmap(i);
        if (it.addr + it.size > end) {
            after.addr = end, after.size = it.addr + it.size - end, after.offset += end - it.addr;
            c->map[c->maps++] = after;
        }
        if (it.addr < from) it.size = from - it.addr, c->map[c->maps++] = it;
    }
    return 0;
}
/* The buffers that work names. */
static int name(uint64_t chunk) {
    struct drm_amdgpu_bo_list_in list;
    if (get(&list, chunk, sizeof list)) return EFAULT;
    if (list.bo_info_size < sizeof(struct drm_amdgpu_bo_list_entry)) return EINVAL;
    for (uint32_t i = 0; i < list.bo_number; i++) {
        struct drm_amdgpu_bo_list_entry it;
        if (get(&it, list.bo_info_ptr + i * (uint64_t)list.bo_info_size, sizeof it)) return EFAULT;
        BO(it.bo_handle);
        bo->named = work;
    }
    return 0;
}

static int run(unsigned long request, void *argument, struct answer *answer) {
    // As drm_ioctl_permit: whoever has not been let in by the desktop may ask for the version, and nothing else.
    if (is_first && (request & 0xff)) return EACCES;
    switch (request & 0xff) {
    case 0x09: {
        struct drm_gem_close *it = argument;
        if (it->handle >= BOS || !c->bo[it->handle].is) return EINVAL;
        struct bo *bo = &c->bo[it->handle];
        for (int i = c->maps; i-- > 0;) if (c->map[i].bo == it->handle) unmap(i);
        if (!bo->lent) leave(bo->store, us);
        memset(bo, 0, sizeof *bo);
        return 0;
    }
    case 0x00: {
        struct { int major, minor, patch, pad; uint64_t name_len, name, date_len, date, desc_len, desc; } *it = argument;
        if (it->name_len >= 6 && put(it->name, "amdgpu", 6)) return EFAULT;
        it->major = 3, it->minor = 64, it->name_len = 6, it->date_len = it->desc_len = 0;
        return 0;
    }
    case 0x2d: {
        struct drm_prime_handle *it = argument;
        if (it->flags & ~(uint32_t)(O_CLOEXEC | O_RDWR)) return EINVAL;
        BO(it->handle);
        if (bo->lent || bo->flags & AMDGPU_GEM_CREATE_VM_ALWAYS_VALID) return EPERM;
        // A program is taken to keep what it exports. The mover only looks.
        if (!is_mover) stores[bo->store].has += 1 << 16;
        answer->store = bo->store;
        answer->count = 1 + stores[bo->store].has;
        return 0;
    }
    case 0x2e: {
        struct drm_prime_handle *it = argument;
        uint32_t store = 0;
        char path[64];
        snprintf(path, sizeof path, "/proc/%d/fd/%d", pid, it->fd);
        int from = open(path, O_RDONLY);
        if (from < 0 || pread(from, &store, 4, 0) != 4 || !store || store > count_stores) return EINVAL;
        close(from);
        // Whoever has it already gets the same number.
        for (uint32_t i = 1; i < BOS; i++) if (c->bo[i].is && !c->bo[i].lent && c->bo[i].store == store) return it->handle = i, 0;
        it->handle = new_bo((struct bo){.is = 1, .store = store, .size = stores[store].size, .align = 4096,
                                        .domains = AMDGPU_GEM_DOMAIN_VRAM, .flags = AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED});
        if (!it->handle) return ENOMEM;
        hold(store);
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_CREATE: {
        union drm_amdgpu_gem_create *it = argument;
        uint64_t size = (it->in.bo_size + 4095) & ~4095ull;
        // Memory of the computer, the card or both; the special areas are not here, nor encrypted memory.
        if (it->in.domain_flags & ~SETTABLE || it->in.domain_flags & AMDGPU_GEM_CREATE_ENCRYPTED || !it->in.domains || it->in.domains & ~7ull)
            return EINVAL;
        if (!size || count_stores + 1 == STORES || fresh + size + 131072 > ALL) return ENOMEM;
        stores[++count_stores] = (struct store){0, fresh, size};
        // With room between two, for what is before each, and so that none seems to go on in the next.
        fresh += ((size + 0xffff) & ~0xffffull) + 65536;
        // The kernel takes the first flag for a hint, and sets it when the processor touches the buffer.
        int n = new_bo((struct bo){.is = 1, .store = count_stores, .size = size, .align = (it->in.alignment + 4095) & ~4095ull, .domains = it->in.domains,
            .flags = (it->in.domain_flags & ~(uint64_t)AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED) | AMDGPU_GEM_CREATE_VRAM_CLEARED});
        if (!n) return ENOMEM;
        *HEAD(count_stores) = (struct head){.magic = MAGIC, .size = size, .is_closed = !!(c->bo[n].flags & AMDGPU_GEM_CREATE_NO_CPU_ACCESS)};
        hold(count_stores);
        memset(it, 0, sizeof *it);
        it->out.handle = n;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_USERPTR: {
        struct drm_amdgpu_gem_userptr *it = argument;
        if (!it->addr || (it->addr | it->size) % 4096 || !it->size || it->flags & ~15u) return EINVAL;
        if (!(it->flags & (AMDGPU_GEM_USERPTR_READONLY | AMDGPU_GEM_USERPTR_REGISTER))) return EACCES;
        it->handle = new_bo((struct bo){.is = 1, .lent = 1, .size = it->size, .domains = AMDGPU_GEM_DOMAIN_GTT, .align = it->addr});
        return it->handle ? 0 : ENOMEM;
    }
    case 0x40 + DRM_AMDGPU_GEM_MMAP: {
        union drm_amdgpu_gem_mmap *it = argument;
        BO(it->in.handle);
        if (bo->lent || bo->flags & AMDGPU_GEM_CREATE_NO_CPU_ACCESS) return EPERM;
        bo->flags |= AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED;
        it->out.addr_ptr = stores[bo->store].at;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_WAIT_IDLE: {
        union drm_amdgpu_gem_wait_idle *it = argument;
        BO(it->in.handle);
        (void)bo;
        memset(it, 0, sizeof *it);
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_METADATA: {
        struct drm_amdgpu_gem_metadata *it = argument;
        BO(it->handle);
        if (it->op == AMDGPU_GEM_METADATA_OP_GET_METADATA) memcpy(&it->data, &bo->meta.data, sizeof it->data);
        else if (it->op == AMDGPU_GEM_METADATA_OP_SET_METADATA) {
            if (it->data.data_size_bytes > sizeof it->data.data) return EINVAL;
            // Without words the flags stay what they were.
            uint64_t flags = it->data.data_size_bytes ? it->data.flags : bo->meta.data.flags;
            memcpy(&bo->meta.data, &it->data, sizeof it->data);
            bo->meta.data.flags = flags;
        }
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_OP: {
        struct { uint32_t handle, op; uint64_t value; uint32_t count, pad; } *it = argument;
        if (it->pad) return EINVAL;
        BO(it->handle);
        if (it->op == 0) {
            uint64_t made[4] = {bo->size, bo->lent ? 0 : bo->align, bo->domains, bo->flags};
            return put(it->value, made, sizeof made);
        }
        if (it->op == 1) {
            if (bo->lent) return EPERM;
            bo->domains = it->value & 7;
            return 0;
        }
        if (it->op != 2) return EINVAL;
        // All of them, or only how many.
        uint32_t n = 0, most = 0;
        for (int i = 0; i < c->maps; i++) most += c->map[i].bo == it->handle;
        for (int i = 0; i < c->maps; i++) if (c->map[i].bo == it->handle) {
            uint64_t addr = c->map[i].addr;
            uint64_t entry[4] = {addr >= HOLE ? addr | ~BITS : addr, c->map[i].size, c->map[i].offset, c->map[i].flags};
            if (most <= it->count && put(it->value + n * sizeof entry, entry, sizeof entry)) return EFAULT;
            n++;
        }
        it->count = n;
        return 0;
    }
    case 0x59: {        // list the buffers
        struct { uint64_t entries; uint32_t count, pad; } *it = argument;
        uint32_t n = 0, most = 0;
        for (uint32_t i = 1; i < BOS; i++) most += c->bo[i].is;
        for (uint32_t i = 1; i < BOS && most <= it->count; i++) if (c->bo[i].is) {
            struct bo *bo = &c->bo[i];
            struct { uint32_t handle, flags; uint64_t size, domains, flags_of, align; } entry = {i, 0, bo->size, bo->domains, bo->flags & SETTABLE, bo->lent ? 0 : bo->align};
            if (put(it->entries + n * sizeof entry, &entry, sizeof entry)) return EFAULT;
            n++;
        }
        it->count = most;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_VA: {
        struct drm_amdgpu_gem_va *it = argument;
        uint64_t from = it->va_address & BITS, end;
        if (it->va_address < 65536 || (it->va_address >= HOLE && it->va_address < ~BITS + HOLE)) return EINVAL;
        if (__builtin_add_overflow(from, it->map_size, &end) || end > TOP) return EINVAL;
        if (it->flags & ~(uint32_t)ALL_VM_FLAGS && it->flags & ~(uint32_t)PRT_FLAGS) return EINVAL;
        uint32_t op = it->operation, handle = it->flags & AMDGPU_VM_PAGE_PRT ? 0 : it->handle;
        if (op < AMDGPU_VA_OP_MAP || op > AMDGPU_VA_OP_REPLACE) return EINVAL;
        if (is_mover && (op == AMDGPU_VA_OP_CLEAR || op == AMDGPU_VA_OP_REPLACE || !handle)) return ENOTSUP;
        // Without a number it is an area without a buffer.
        uint64_t most = ~0ull;
        if (handle && op != AMDGPU_VA_OP_CLEAR) { BO(handle); most = bo->size; }
        if (!handle && op != AMDGPU_VA_OP_CLEAR && !(it->flags & AMDGPU_VM_PAGE_PRT)) return ENOENT;
        if (op == AMDGPU_VA_OP_UNMAP) {
            for (int i = 0; i < c->maps; i++) if (c->map[i].bo == handle && c->map[i].addr / 4096 == from / 4096) return unmap(i), 0;
            return ENOENT;
        }
        if ((from | it->map_size) % 4096 || !it->map_size) return EINVAL;
        if (op == AMDGPU_VA_OP_CLEAR) return clear(from, it->map_size);
        if (it->offset_in_bo % 4096 || __builtin_add_overflow(it->offset_in_bo, it->map_size, &end) || end > most) return EINVAL;
        if (op == AMDGPU_VA_OP_REPLACE) { int error = clear(from, it->map_size); if (error) return error; }
        else for (int i = 0; i < c->maps; i++)
            if (from < c->map[i].addr + c->map[i].size && c->map[i].addr < from + it->map_size) return EINVAL;
        if (c->maps == MAPS) return ENOMEM;
        c->map[c->maps++] = (struct map){from, it->map_size, it->offset_in_bo, handle, it->flags};
        return 0;
    }
    case 0x40 + DRM_AMDGPU_CTX: {
        union drm_amdgpu_ctx *it = argument;
        uint32_t op = it->in.op;
        memset(it, 0, sizeof *it);
        if (op == AMDGPU_CTX_OP_ALLOC_CTX) it->out.alloc.ctx_id = ++c->contexts;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_CS: {
        union drm_amdgpu_cs *cs = argument;
        int error = 0;
        if (!cs->in.num_chunks || !cs->in.ctx_id || cs->in.ctx_id > (uint32_t)c->contexts) return EINVAL;
        work++;
        // First what it names, then what it does.
        for (uint32_t i = 0; i < 2 * cs->in.num_chunks && !error; i++) {
            uint64_t where;
            struct drm_amdgpu_cs_chunk chunk;
            struct drm_amdgpu_cs_chunk_ib ib;
            if (get(&where, cs->in.chunks + i % cs->in.num_chunks * 8, 8) || get(&chunk, where, sizeof chunk)) return EFAULT;
            if (chunk.chunk_id == AMDGPU_CHUNK_ID_BO_HANDLES && i < cs->in.num_chunks) error = name(chunk.chunk_data);
            if (chunk.chunk_id != AMDGPU_CHUNK_ID_IB || i < cs->in.num_chunks) continue;
            if (get(&ib, chunk.chunk_data, sizeof ib)) return EFAULT;
            error = commands(ib.va_start, ib.ib_bytes);
        }
        cs->out.handle = 1;
        return error;
    }
    case 0x40 + DRM_AMDGPU_WAIT_CS: memset(argument, 0, sizeof(union drm_amdgpu_wait_cs)); return 0;
    case 0x40 + DRM_AMDGPU_INFO: {
        struct drm_amdgpu_info *it = argument;
        char all[1024] = {0};
        if (it->query == AMDGPU_INFO_DEV_INFO) {
            struct drm_amdgpu_info_device *about = (void *)all;
            about->virtual_address_offset = 65536;
            about->virtual_address_max = HOLE;
            about->high_va_offset = ~BITS + HOLE;
            about->high_va_max = ~BITS + TOP;
        } else if (it->query == AMDGPU_INFO_HW_IP_INFO) {
            struct drm_amdgpu_info_hw_ip *engine = (void *)all;
            engine->hw_ip_version_major = 7;
            engine->available_rings = 3;
        } else if (it->query == AMDGPU_INFO_MEMORY) {
            uint64_t *sizes = (void *)all;
            sizes[0] = sizes[1] = 16ull << 30;
        } else return EINVAL;
        return put(it->return_pointer, all, it->return_size < sizeof all ? it->return_size : sizeof all);
    }
    }
    return EINVAL;
}

int main(void) {
    struct sockaddr_un here = {.sun_family = AF_UNIX};
    memcpy(here.sun_path, "\0ferestre-no-card", 17);
    mkdir("/dev/dri", 0755);
    file = open(NODE, O_RDWR | O_CREAT | O_EXCL, 0666);
    if (file < 0 || fchmod(file, 0666) || ftruncate(file, ALL)) { perror(NODE); return 1; }
    int first = open(FIRST, O_RDWR | O_CREAT | O_EXCL, 0666);
    if (first < 0 || fchmod(first, 0666) || ftruncate(first, ALL)) { perror(FIRST); return 1; }
    close(first);
    memory = mmap(0, ALL, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_NORESERVE, file, 0);
    int door = socket(AF_UNIX, SOCK_SEQPACKET, 0);
    if (memory == MAP_FAILED || bind(door, (void *)&here, sizeof here.sun_family + 17) || listen(door, 64)) { perror("no card"); return 1; }
    puts("ready");
    fflush(stdout);
    // A program can be stopped between its call and its question: the others go on.
    struct pollfd open_ones[512] = {{door, POLLIN, 0}};
    int count = 1;
    while (poll(open_ones, count, -1) > 0 || errno == EINTR) {
        int line;
        if (open_ones[0].revents && count < 512 && (line = accept(door, 0, 0)) >= 0) open_ones[count++] = (struct pollfd){line, POLLIN, 0};
        int at = 1;
        while (at < count && !open_ones[at].revents) at++;
        if (at == count) continue;
        line = open_ones[at].fd;
        open_ones[at] = open_ones[--count];
        struct ask it;
        struct answer answer = {0};
        struct ucred who;
        socklen_t size = sizeof who;
        if (recv(line, &it, sizeof it, MSG_DONTWAIT) == sizeof it && !getsockopt(line, SOL_SOCKET, SO_PEERCRED, &who, &size)) {
            char path[64], name[32] = "";
            pid = it.pid ? it.pid : who.pid;    // a sandbox has other numbers
            snprintf(path, sizeof path, "/proc/%d/comm", pid);
            FILE *comm = fopen(path, "r");
            if (comm) { if (!fgets(name, sizeof name, comm)) *name = 0; fclose(comm); }
            is_mover = !strncmp(name, "vram_move", 9) || !strncmp(name, "ferestre", 8) || !strncmp(name, "graphics", 8);
            c = clients[answer.client = us = number_of(it.fd)];
            if (!c) answer.error = EBADF;
            else if (it.request) {
                char argument[1024] = {0};
                size = it.request >> 16 & 0x3fff;
                answer.error = size > sizeof argument ? EINVAL : get(argument, it.argument, size);
                if (!answer.error) answer.error = run(it.request, argument, &answer);
                if (it.request >> 31 & 1 && !answer.error) answer.error = put(it.argument, argument, size);
            } else for (int i = 1; i < BOS; i++) if (c->bo[i].is)
                *(c->bo[i].domains & AMDGPU_GEM_DOMAIN_VRAM ? &answer.vram : &answer.gtt) += c->bo[i].size;
            if (send(line, &answer, sizeof answer, MSG_NOSIGNAL) < 0) {}
        }
        close(line);
    }
    return 1;
}
#endif
