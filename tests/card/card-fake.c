// A stand-in for the amdgpu driver, to try card_anew and card-state where there is no
// card. It keeps to what Linux 7.4 does where the two depend on it: numbers are given
// out lowest first, a new file has nothing of an old one, contexts count from 1, an
// address is mapped once, what is not mapped is a fault. It "runs" work at once, on
// the processor. What a real card does with commands, caches or packed pictures it
// cannot show.
//
// It refuses what the kernel refuses (read in Linux 7.4: drm_gem.c, drm_syncobj.c, drm_prime.c, ttm_bo_vm.c, amdgpu_gem.c,
// amdgpu_vm.c, amdgpu_ttm.c, amdgpu_ctx.c of 7.3):
// - a buffer is mapped only from its start, never past its end, never as a private copy, and only through a card
//   file that has it. A piece from its middle comes from a mapping that was taken apart, or moved with mremap
// - flags, areas and padding that a call does not know, and sizes and addresses that are not of whole pages
// - lent memory that is not there, is of a file, or cannot be written; a context above the normal priority
// With CARD_FAKE_VRAM and CARD_FAKE_GTT (MB) the card's and the computer's memory for it have an end. As in the kernel
// (amdgpu_gem_create_ioctl, ttm_bo_evict): who wants more of the card has older buffers moved to the computer's, which still
// belong on the card. If none can be moved, which SIGUSR1 has it do from then on, the new one may be in either from then on.
// What it cannot do: the kernel never makes one mapping of two pieces that go on in each other.
//
//   card-fake.so   loaded into the programs (LD_PRELOAD): sends each call for the card on
//   card-fake      the driver itself, one process, as calls must not be cut in two
//                  when a program is stopped
//
// Files of buffers (dma-bufs) and of syncobjs are ordinary files without a name, the same one
// wherever it goes, and the driver counts who has them. A call for the card that does not come
// through the library, as the tool has the program's own threads make them, is caught with
// CARD_FAKE_RAW=1 in the program's environment (seccomp's user notification).
//
// `/dev/dri/renderD128` is an ordinary file, which holds all buffers: so it runs only in
// a container, see run-fake.sh. An open file is known by its position,
// which descriptors share, as they do an open card.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <dirent.h>
#include <stdarg.h>
#include <stdint.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/ptrace.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/user.h>
#include <time.h>
#include <unistd.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <drm/amdgpu_drm.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#define NODE "/dev/dri/renderD128"
#define SOCKET "/dev/card-fake"
#define ALL (64ull << 30)
#define PAGE 4096ul
#define MAGIC 0x6361726420627566ull
// On the page before each buffer: how long it is, and the card files that have it, each as often as it does.
enum { HOLDERS = (4096 - 24) / 4 };
struct head { uint64_t magic, size; uint32_t is_closed, count, holder[HOLDERS]; };
struct ask { int pid, fd; unsigned long request; uint64_t argument; };
struct answer { int error; int has_file; uint64_t client; };
// What is asked besides the card's calls.
enum { WHO, END, CATCH, COUNT };
#define PICTURE "card-fake-dmabuf"
#define SYNC "card-fake-syncobj"
#define SYNC_FILE "card-fake-sync_file"
// Both calls that make a descriptor have it here.
#define AT_FD 8

static ssize_t send_with(int line, const void *what, size_t size, int file)
{
    union { char room[CMSG_SPACE(sizeof(int))]; struct cmsghdr head; } control = { 0 };
    struct iovec body = { (void *)what, size };
    struct msghdr it = { .msg_iov = &body, .msg_iovlen = 1 };
    if (file >= 0) {
        it.msg_control = &control; it.msg_controllen = sizeof control;
        control.head = (struct cmsghdr){ CMSG_LEN(sizeof(int)), SOL_SOCKET, SCM_RIGHTS };
        memcpy(CMSG_DATA(&control.head), &file, sizeof file);
    }
    return sendmsg(line, &it, MSG_NOSIGNAL);
}
static ssize_t receive_with(int line, void *what, size_t size, int *file, int how)
{
    union { char room[CMSG_SPACE(sizeof(int))]; struct cmsghdr head; } control = { 0 };
    struct iovec body = { what, size };
    struct msghdr it = { .msg_iov = &body, .msg_iovlen = 1, .msg_control = &control, .msg_controllen = sizeof control };
    ssize_t got = recvmsg(line, &it, how | MSG_CMSG_CLOEXEC);
    *file = -1;
    if (got > 0 && CMSG_FIRSTHDR(&it)) memcpy(file, CMSG_DATA(CMSG_FIRSTHDR(&it)), sizeof *file);
    return got;
}

#ifndef SERVER
#include <dlfcn.h>
static int ask_with(int pid, int fd, unsigned long request, void *argument, struct answer *answer, int *file)
{
    struct sockaddr_un to = { AF_UNIX, SOCKET };
    struct ask it = { pid, fd, request, (uintptr_t)argument };
    int line = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    while (connect(line, (void *)&to, sizeof to) && errno == EINTR);
    ssize_t done;
    while ((done = send_with(line, &it, sizeof it, request == CATCH ? fd : -1)) < 0 && errno == EINTR);
    while ((done = receive_with(line, answer, sizeof *answer, file, 0)) < 0 && errno == EINTR);
    // The kernel can say that the other side is gone just before it finds the answer.
    if (!done) done = receive_with(line, answer, sizeof *answer, file, 0);
    int why = errno;
    close(line);
    if (done != sizeof *answer) fprintf(stderr, "card-fake: line %d, %zd bytes, %s\n", line, done, strerror(why));
    return done == sizeof *answer ? 0 : -1;
}
static int ask(int pid, int fd, unsigned long request, void *argument, struct answer *answer)
{
    int file;
    return ask_with(pid, fd, request, argument, answer, &file);
}
static ssize_t real_link(const char *path, char *to, size_t size)
{
    return syscall(SYS_readlinkat, AT_FDCWD, path, to, size);
}
static int is_node(const char *path)
{
    char link[256];
    ssize_t size = real_link(path, link, sizeof link - 1);
    link[size > 0 ? size : 0] = 0;
    return !strcmp(link, NODE) ? 1 : strstr(link, PICTURE) ? 2 : 0;
}
// As the kernel names them.
ssize_t readlink(const char *path, char *to, size_t size)
{
    ssize_t done = real_link(path, to, size);
    static const char *names[][2] = { { "/memfd:" PICTURE, "/dmabuf:" }, { "/memfd:" SYNC, "anon_inode:syncobj_file" },
        { "/memfd:" SYNC_FILE, "anon_inode:sync_file" } };
    for (int i = 0; i < 3; i++) {
        size_t length = strlen(names[i][0]), other = strlen(names[i][1]);
        if (done >= (ssize_t)length && size >= other && !memcmp(to, names[i][0], length) && (done == (ssize_t)length || to[length] == ' ')) {
            memcpy(to, names[i][1], other);
            return other;
        }
    }
    return done;
}
__attribute__((constructor)) static void catch_raw_calls(void)
{
    if (!getenv("CARD_FAKE_RAW")) return;
    struct sock_filter code[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_ioctl, 0, 5),
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, args[1])),
        BPF_STMT(BPF_ALU | BPF_RSH | BPF_K, 8),
        BPF_STMT(BPF_ALU | BPF_AND | BPF_K, 0xff),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, 'd', 0, 1),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_USER_NOTIF),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    struct sock_fprog all = { sizeof code / sizeof *code, code };
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    int listener = syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_NEW_LISTENER | SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV, &all);
    // EBUSY: whoever started this has one already, which counts for this too.
    if (listener < 0) { if (errno != EBUSY) perror("card-fake: seccomp"); return; }
    struct answer answer;
    if (ask(getpid(), listener, CATCH, 0, &answer)) abort();
    close(listener);
}
int ioctl(int fd, unsigned long request, ...)
{
    va_list list;
    va_start(list, request);
    void *argument = va_arg(list, void *);
    va_end(list);
    char path[64];
    snprintf(path, sizeof path, "/proc/self/fd/%d", fd);
    if ((request >> 8 & 0xff) != 'd' || is_node(path) != 1) return syscall(SYS_ioctl, fd, request, argument);
    struct answer answer;
    int file;
    for (;;) {
        if (ask_with(getpid(), fd, request, argument, &answer, &file)) { errno = EIO; return -1; }
        // The driver itself does not wait.
        unsigned number = request & 0xff;
        if (answer.error != ETIME || (number != 0xc3 && number != 0xca)) break;
        struct timespec now;
        clock_gettime(CLOCK_MONOTONIC, &now);
        if (now.tv_sec * 1000000000ll + now.tv_nsec >= *(int64_t *)((char *)argument + (number == 0xc3 ? 8 : 16))) break;
        usleep(500);
    }
    if (answer.has_file) {
        if ((request & 0xff) == 0x2d && !(((struct drm_prime_handle *)argument)->flags & O_CLOEXEC)) fcntl(file, F_SETFD, 0);
        *(int *)((char *)argument + AT_FD) = file;
    }
    errno = answer.error;
    return answer.error ? -1 : 0;
}
// What the kernel says to mapping `size` bytes of the card `file` from `offset`, asked through card file `client`.
static int may_map(int file, uint32_t client, uint64_t size, int flags, uint64_t offset)
{
    struct head it;
    if (offset % PAGE || offset < PAGE || !size || pread(file, &it, sizeof it, offset - PAGE) != sizeof it || it.magic != MAGIC ||
        (size + PAGE - 1) / PAGE * PAGE > it.size) return EINVAL;
    uint32_t i = 0;
    while (i < it.count && it.holder[i] != client) i++;
    if (!client || i == it.count) return EACCES;
    if (it.is_closed) return EPERM;
    return (flags & MAP_TYPE) == MAP_PRIVATE ? EINVAL : 0;
}
#define MMAP(name) void *name(void *at, size_t size, int access, int flags, int fd, off_t offset) { \
    char path[64]; int error; \
    snprintf(path, sizeof path, "/proc/self/fd/%d", fd); \
    if (fd >= 0 && !(flags & MAP_ANONYMOUS) && is_node(path) == 1 && \
        (error = may_map(fd, lseek(fd, 0, SEEK_CUR), size, flags, offset))) { errno = error; return MAP_FAILED; } \
    return (void *)syscall(SYS_mmap, at, size, access, flags, fd, offset); }
MMAP(mmap)
MMAP(mmap64)

// The tool has another program make calls, which do not come by here: they are looked at as it writes them there. One
// that the kernel would refuse gets an offset that it does refuse.
struct device { int fd, file; uint32_t client; };
static struct device device_of(int pid, int fd)
{
    struct device it = { fd, -1, 0 };
    char path[64], line[128];
    snprintf(path, sizeof path, "/proc/%d/fd/%d", pid, fd);
    if (is_node(path) != 1) return it;
    it.file = syscall(SYS_openat, AT_FDCWD, NODE, O_RDONLY | O_CLOEXEC);
    snprintf(path, sizeof path, "/proc/%d/fdinfo/%d", pid, fd);
    int info = syscall(SYS_openat, AT_FDCWD, path, O_RDONLY | O_CLOEXEC);
    ssize_t size = info < 0 ? 0 : read(info, line, sizeof line - 1);
    line[size > 0 ? size : 0] = 0;
    if (info >= 0) close(info);
    sscanf(line, "pos: %u", &it.client);
    return it;
}
static void look_at_call(int pid, uint64_t number, uint64_t *with, struct device *last)
{
    if (number == SYS_mremap && with[1] < with[2]) with[0] |= 1; // none grows
    if (number != SYS_mmap || with[3] & MAP_ANONYMOUS) return;
    if (last->fd != (int)with[4]) {
        if (last->file >= 0) close(last->file);
        *last = device_of(pid, with[4]);
    }
    if (last->file >= 0 && may_map(last->file, last->client, with[1], with[3], with[5])) with[5] |= 1;
}
ssize_t process_vm_writev(pid_t pid, const struct iovec *from, unsigned long count, const struct iovec *to, unsigned long many, unsigned long flags)
{
    // As in crates/ferestre-vram/src/trace.rs: a list of eight words each, the number, what must come out, and six more.
    uint64_t *list = 0;
    struct iovec changed = *from;
    size_t calls = count == 1 && from->iov_len % 64 == 0 ? from->iov_len / 64 : 0;
    for (size_t i = 0; i < calls; i++) {
        uint64_t number = ((uint64_t *)from->iov_base)[i * 8];
        if (number != SYS_mmap && number != SYS_mremap && number != SYS_madvise) calls = 0;
    }
    if (calls) {
        list = malloc(from->iov_len);
        memcpy(list, from->iov_base, from->iov_len);
        struct device last = { -1, -1, 0 };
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
long ptrace(enum __ptrace_request request, ...)
{
    va_list list;
    va_start(list, request);
    int pid = va_arg(list, int);
    void *at = va_arg(list, void *), *data = va_arg(list, void *);
    va_end(list);
    struct user_regs_struct now;
    if (request == PTRACE_SETREGS && ((struct user_regs_struct *)data)->rax == SYS_mmap) {
        now = *(struct user_regs_struct *)data;
        uint64_t with[] = { now.rdi, now.rsi, now.rdx, now.r10, now.r8, now.r9 };
        struct device last = { -1, -1, 0 };
        look_at_call(pid, SYS_mmap, with, &last);
        if (last.file >= 0) close(last.file);
        now.r9 = with[5];
        data = &now;
    }
    return syscall(SYS_ptrace, request, pid, at, data);
}
static int open_info(const char *path)
{
    // /proc/PID/fdinfo/FD
    char who[32], link[96], text[2048];
    int fd;
    if (sscanf(path, "/proc/%31[^/]/fdinfo/%d", who, &fd) != 2) return -1;
    snprintf(link, sizeof link, "/proc/%s/fd/%d", who, fd);
    int kind = is_node(link);
    if (!kind) return -1;
    int real = syscall(SYS_openat, AT_FDCWD, path, O_RDONLY | O_CLOEXEC);
    ssize_t size = real < 0 ? 0 : read(real, text, 1024);
    if (real >= 0) close(real);
    if (size < 0) size = 0;
    struct answer answer;
    int pid = strcmp(who, "self") ? atoi(who) : getpid();
    if (ask(pid, fd, kind == 2 ? COUNT : WHO, 0, &answer)) return -1;
    if (kind == 2) size += snprintf(text + size, 100, "count:\t%llu\nexp_name:\tdrm\n", (unsigned long long)answer.client);
    else {
        size += snprintf(text + size, 500, "drm-driver:\tamdgpu\ndrm-client-id:\t%llu\ndrm-pdev:\t0000:03:00.0\n"
            "drm-total-vram:\t4 KiB\ndrm-engine-gfx:\t5 ns\n", (unsigned long long)answer.client);
    }
    int fake = memfd_create("fdinfo", MFD_CLOEXEC);
    if (write(fake, text, size) != size) abort();
    lseek(fake, 0, SEEK_SET);
    return fake;
}
#define OPEN(name) int name(const char *path, int flags, ...) { \
    va_list list; va_start(list, flags); int mode = va_arg(list, int); va_end(list); \
    int fake = strncmp(path, "/proc/", 6) ? -1 : open_info(path); \
    return fake >= 0 ? fake : (int)syscall(SYS_openat, AT_FDCWD, path, flags, mode); }
OPEN(open)
OPEN(open64)

// What Mesa asks libdrm for, which looks into /sys.
#include <xf86drm.h>
static drmPciBusInfo bus = { 0, 3, 0, 0 };
static drmPciDeviceInfo about = { 0x1002, 0x7550, 0x1da2, 0xe489, 0xc0 };
int drmGetDevices2(uint32_t flags, drmDevicePtr *all, int most)
{
    (void)flags;
    if (!all || most < 1) return 1;
    drmDevicePtr it = calloc(1, sizeof *it);
    it->nodes = calloc(DRM_NODE_MAX, sizeof(char *));
    it->nodes[DRM_NODE_RENDER] = NODE;
    it->available_nodes = 1 << DRM_NODE_RENDER;
    it->bustype = DRM_BUS_PCI;
    it->businfo.pci = &bus;
    it->deviceinfo.pci = &about;
    all[0] = it;
    return 1;
}
void drmFreeDevices(drmDevicePtr *all, int count) { (void)all; (void)count; }
void drmFreeDevice(drmDevicePtr *it) { (void)it; }
int drmGetDevice2(int fd, uint32_t flags, drmDevicePtr *it) { (void)fd; drmGetDevices2(flags, it, 1); return 0; }
int drmGetDeviceFromDevId(dev_t id, uint32_t flags, drmDevicePtr *it) { (void)id; drmGetDevices2(flags, it, 1); return 0; }
int drmGetNodeTypeFromFd(int fd) { (void)fd; return DRM_NODE_RENDER; }

#else
#include "mix.h"
#include "mix-code.h"
static char *memory; // of all buffers
static uint64_t fresh = 1 << 20; // never given out twice, for old content to be noticed
static unsigned faults;
static int no_work; // take commands, and only copy: for programs with all of a driver
static FILE *answers; // of a real card to questions, from card-info.py
static uint64_t most_card = 16ull << 30, most_shared = 16ull << 30; // bytes
static int has_limits;
static volatile sig_atomic_t is_stuck; // nothing leaves the card
static void get_stuck(int number) { (void)number; is_stuck = 1; }

// Card files share these, and files of them: so they stay for as long as this runs.
struct bo { int lent, is_there; ino_t number; int file; uint64_t size, align, domains, flags, at; struct drm_amdgpu_gem_metadata meta; };
struct map { uint64_t addr, size, offset; uint32_t bo, flags; };
struct sync { int given; uint64_t point; };
struct file { ino_t number; struct sync *sync; };
static struct file files[1 << 16];
static int count_files;
static struct bo *exported[1 << 16];
static int count_exported;
struct ctx { int is; uint64_t next[3][4]; };
enum { BOS = 32768, MAPS = 65536, SYNCS = 4096, CTXS = 256, CLIENTS = 1 << 14 };
// `named`: this card file has the buffer's file too, once that was made or taken in here.
struct client { struct bo *bo[BOS]; char named[BOS]; struct map map[MAPS]; int maps; struct sync *sync[SYNCS]; struct ctx ctx[CTXS]; int pid; };
static struct client *clients[CLIENTS];
static int count_clients, pid;
static struct client *c;
static uint32_t us; // the number of `c`
// Of a kernel newer than the header, perhaps.
#define SETTABLE 0x1f6cfull
#define ALL_VM_FLAGS (AMDGPU_VM_DELAY_UPDATE | AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE | AMDGPU_VM_PAGE_EXECUTABLE | \
                      AMDGPU_VM_MTYPE_MASK | 1 << 9)
#define PRT_FLAGS (AMDGPU_VM_DELAY_UPDATE | AMDGPU_VM_PAGE_PRT)
#define HEAD(bo) ((struct head *)(memory + (bo)->at - PAGE))
static void hold(struct bo *bo)
{
    if (!bo->lent && HEAD(bo)->count < HOLDERS) HEAD(bo)->holder[HEAD(bo)->count++] = us;
}
static void leave(struct bo *bo)
{
    for (uint32_t i = 0; !bo->lent && i < HEAD(bo)->count; i++) if (HEAD(bo)->holder[i] == us) {
        HEAD(bo)->holder[i] = HEAD(bo)->holder[--HEAD(bo)->count];
        return;
    }
}

static int get(void *to, uint64_t from, size_t size)
{
    struct iovec a = { to, size }, b = { (void *)from, size };
    return process_vm_readv(pid, &a, 1, &b, 1, 0) == (ssize_t)size ? 0 : EFAULT;
}
static int put(uint64_t to, const void *from, size_t size)
{
    struct iovec a = { (void *)from, size }, b = { (void *)to, size };
    return process_vm_writev(pid, &a, 1, &b, 1, 0) == (ssize_t)size ? 0 : EFAULT;
}

// The memory at address `addr`, as far as it goes on: 0 for none. `*prt` for a sparse piece.
// The first map that ends after `addr`: they are in order.
static int after(uint64_t addr)
{
    int low = 0, high = c->maps;
    while (low < high) {
        int middle = (low + high) / 2;
        if (c->map[middle].addr + c->map[middle].size <= addr) low = middle + 1;
        else high = middle;
    }
    return low;
}
static char *at(uint64_t addr, uint64_t *left, int *prt, uint32_t access)
{
    int i = after(addr);
    if (i < c->maps && c->map[i].addr <= addr) {
        struct map *it = &c->map[i];
        *left = it->addr + it->size - addr;
        *prt = !it->bo;
        if (*prt) return 0;
        if (~it->flags & access) return 0;
        struct bo *bo = c->bo[it->bo];
        return (bo->lent ? (char *)0 : memory) + bo->at + it->offset + (addr - it->addr);
    }
    *left = 4096 - addr % 4096;
    *prt = 0;
    return 0;
}
static int is_lent(uint64_t addr)
{
    int i = after(addr);
    return i < c->maps && c->map[i].addr <= addr && c->map[i].bo && c->bo[c->map[i].bo]->lent;
}
static void fault(uint64_t addr, const char *what)
{
    if (faults++ < 10) fprintf(stderr, "card-fake: page fault: %s at %#llx of client %ld\n", what, (unsigned long long)addr, 0l);
}
static void copy(uint64_t from, uint64_t to, uint64_t size)
{
    static char block[1 << 20];
    while (size) {
        uint64_t some, more; int prt;
        char *here = at(from, &some, &prt, AMDGPU_VM_PAGE_READABLE);
        uint64_t now = size < some ? size : some;
        if (now > sizeof block) now = sizeof block;
        if (!here) { if (!prt) fault(from, "copy reads"); memset(block, 0, now); }
        else if (is_lent(from)) { if (get(block, (uintptr_t)here, now)) fault(from, "lent memory"); }
        else memcpy(block, here, now);
        for (uint64_t done = 0; done < now;) {
            here = at(to + done, &more, &prt, AMDGPU_VM_PAGE_WRITEABLE);
            uint64_t part = now - done < more ? now - done : more;
            if (!here) { if (!prt) fault(to + done, "copy writes"); }
            else if (is_lent(to + done)) { if (put((uintptr_t)here, block + done, part)) fault(to, "lent memory"); }
            else memcpy(here, block + done, part);
            done += part;
        }
        from += now; to += now; size -= now;
    }
}
static uint32_t load(uint64_t addr)
{
    uint64_t left; int prt;
    char *here = at(addr, &left, &prt, AMDGPU_VM_PAGE_READABLE);
    if (!here) { if (!prt) fault(addr, "shader reads"); return 0; }
    return *(uint32_t *)here;
}
static void dispatch(uint32_t *reg, uint32_t groups)
{
    #define SH(a) reg[(a - 0xb000) / 4]
    uint64_t left; int prt;
    uint64_t pc = (uint64_t)SH(0xb834) << 40 | (uint64_t)SH(0xb830) << 8;
    if (pc >> 47) pc |= 0xffff000000000000ull;
    char *code = at(pc, &left, &prt, AMDGPU_VM_PAGE_EXECUTABLE);
    if (!code || memcmp(code, mix_code, sizeof mix_code)) { fault(pc, "no such shader"); return; }
    if (SH(0xb848) != RSRC1 || SH(0xb84c) != RSRC2 || SH(0xb81c) != 64) { fault(pc, "wrong registers"); return; }
    uint32_t *user = &SH(0xb900), key = user[8], loops = user[9];
    #define TWO(n) (user[n] | (uint64_t)user[n + 1] << 32)
    uint32_t words = groups * 64;
    static uint32_t line[1024];
    for (uint32_t i = 0; i < words; i += 1024) {
        uint32_t some = words - i < 1024 ? words - i : 1024;
        uint64_t in = i * 4ull, window = in % WINDOW;
        char *from = at(TWO(0) + in, &left, &prt, AMDGPU_VM_PAGE_READABLE);
        char *to = at(TWO(2) + in, &left, &prt, AMDGPU_VM_PAGE_WRITEABLE);
        if (!from || !to) { fault(TWO(0) + in, "shader"); return; }
        for (uint32_t k = 0; k < some; k++) line[k] = ((uint32_t *)from)[k];
        // One look for a page tells about all of it.
        for (int range = 4; range <= 6; range += 2) {
            uint64_t there = TWO(range) + window;
            char *page = at(there, &left, &prt, AMDGPU_VM_PAGE_READABLE);
            if (!page) load(there);
            else for (uint32_t k = 0; k < some; k++) line[k] += ((uint32_t *)page)[k];
        }
        for (uint32_t k = 0; k < some; k++) ((uint32_t *)to)[k] = mix_word(line[k], i + k, key, loops);
    }
}
static int commands(uint32_t engine, uint64_t addr, uint32_t bytes)
{
    static uint32_t reg[0x400], words[65536];
    uint32_t size = bytes / 4;
    if (size > 65536 || bytes % 4) return EINVAL;
    for (uint32_t i = 0; i < size;) {
        uint64_t left; int prt;
        char *here = at(addr + i * 4ull, &left, &prt, AMDGPU_VM_PAGE_EXECUTABLE);
        if (!here) { fault(addr, "commands"); return 0; }
        uint32_t some = left / 4 < size - i ? left / 4 : size - i;
        memcpy(words + i, here, some * 4);
        i += some;
    }
    if (no_work && engine != AMDGPU_HW_IP_DMA) return 0;
    memset(reg, 0, sizeof reg);
    for (uint32_t i = 0; i < size;) {
        uint32_t it = words[i], *more = words + i + 1;
        if (engine == AMDGPU_HW_IP_DMA) {
            if (!it) { i++; continue; }
            if ((it & 0xffff) != 1) { fault(addr, "copy engine: unknown command"); return 0; }
            copy(more[2] | (uint64_t)more[3] << 32, more[4] | (uint64_t)more[5] << 32, more[0] + 1ull);
            i += it >> 19 & 1 ? 8 : 7;
            continue;
        }
        if (it == 0xffff1000) { i++; continue; }
        uint32_t many = (it >> 16 & 0x3fff) + 1, what = it >> 8 & 0xff;
        if (it >> 30 != 3 || i + 1 + many > size) { fault(addr, "unknown packet"); return 0; }
        if (what == 0x76) memcpy(reg + more[0], more + 1, (many - 1) * 4);
        else if (what == 0x15) {
            if (more[3] != 0x8045 || more[1] != 1 || more[2] != 1) fault(addr, "another dispatch");
            else dispatch(reg, more[0]);
        } else fault(addr, "unknown packet");
        i += 1 + many;
    }
    return 0;
}

static int has_file(int fd) // the number of the client
{
    int process = syscall(SYS_pidfd_open, pid, 0);
    int own = syscall(SYS_pidfd_getfd, process, fd, 0);
    close(process);
    if (own < 0) { perror("card-fake: pidfd_getfd"); return 0; }
    long number = lseek(own, 0, SEEK_CUR);
    if (!number) {
        if (count_clients == CLIENTS - 1) { fprintf(stderr, "card-fake: too many files\n"); exit(1); }
        number = ++count_clients;
        clients[number] = calloc(1, sizeof(struct client));
        clients[number]->pid = pid;
        lseek(own, number, SEEK_SET);
    }
    close(own);
    return number;
}
static int remove_map(int i) { memmove(c->map + i, c->map + i + 1, (--c->maps - i) * sizeof *c->map); return 0; }
static int hits(uint64_t addr, uint64_t size)
{
    int i = after(addr);
    return i < c->maps && c->map[i].addr < addr + size ? i : -1;
}
static int add_map(uint64_t addr, uint64_t size, uint64_t offset, uint32_t bo, uint32_t flags)
{
    if (c->maps == MAPS) return ENOMEM;
    int i = after(addr);
    memmove(c->map + i + 1, c->map + i, (c->maps++ - i) * sizeof *c->map);
    c->map[i] = (struct map){ addr, size, offset, bo, flags };
    return 0;
}
static void clear(uint64_t addr, uint64_t size)
{
    for (int i; (i = hits(addr, size)) >= 0;) {
        struct map old = c->map[i];
        remove_map(i);
        uint64_t end = addr + size, last = old.addr + old.size;
        if (old.addr < addr) add_map(old.addr, addr - old.addr, old.offset, old.bo, old.flags);
        if (last > end) add_map(end, last - end, old.offset + end - old.addr, old.bo, old.flags);
    }
}
// What the kernel says to lending these pages: they are looked at once if the program asks for that.
static int may_lend(uint64_t addr, uint64_t size, uint32_t flags)
{
    if (!addr || !size || (addr | size) % PAGE || flags & ~15u) return EINVAL;
    if (!(flags & (AMDGPU_GEM_USERPTR_READONLY | AMDGPU_GEM_USERPTR_REGISTER))) return EACCES;
    if (!(flags & AMDGPU_GEM_USERPTR_VALIDATE)) return 0;
    char path[64], line[512], access[5];
    unsigned long from, to, offset, inode;
    int error = EFAULT, is_first = 1;
    snprintf(path, sizeof path, "/proc/%d/maps", pid);
    FILE *maps = fopen(path, "r");
    while (maps && fgets(line, sizeof line, maps)) {
        if (sscanf(line, "%lx-%lx %4s %lx %*s %lu", &from, &to, access, &offset, &inode) != 5 || to <= addr) continue;
        if (from > addr) break;
        if (flags & AMDGPU_GEM_USERPTR_ANONONLY && is_first && (inode || to < addr + size)) { error = EPERM; break; }
        if (access[0] != 'r' || (!(flags & AMDGPU_GEM_USERPTR_READONLY) && access[1] != 'w')) break;
        is_first = 0;
        if (to >= addr + size) { error = 0; break; }
        size -= to - addr;
        addr = to;
    }
    if (maps) fclose(maps);
    return error;
}
#define LOWEST(all, most) ({ int i = 1; while (i < most && c->all) i++; i; })
#define BO(n) if ((n) >= BOS || !c->bo[n]) return ENOENT; struct bo *bo = c->bo[n]
#define DEV_HIGH 0xffff800000000000ull

static int find_sync(uint64_t handles, uint32_t i, struct sync **to)
{
    uint32_t handle;
    if (get(&handle, handles + i * 4, 4)) return EFAULT;
    if (!handle || handle >= SYNCS || !c->sync[handle]) return ENOENT;
    *to = c->sync[handle];
    return 0;
}

static ino_t number_of(int file)
{
    struct stat it;
    return fstat(file, &it) ? 0 : it.st_ino;
}
static int take_file(int fd)
{
    int process = syscall(SYS_pidfd_open, pid, 0);
    int own = syscall(SYS_pidfd_getfd, process, fd, 0);
    close(process);
    return own;
}
static ino_t number_in_program(int fd)
{
    int own = take_file(fd);
    ino_t number = own < 0 ? 0 : number_of(own);
    close(own);
    return number;
}
static struct bo *of_number(ino_t number)
{
    for (int i = 0; number && i < count_exported; i++) if (exported[i]->number == number) return exported[i];
    return 0;
}
// Whether anybody has card file `number` open, which would be gone in the kernel otherwise.
static int is_open(int number)
{
    char path[600], link[64], line[64];
    int found = 0;
    DIR *all = opendir("/proc");
    for (struct dirent *process; !found && (process = readdir(all));) {
        if (!atoi(process->d_name) || atoi(process->d_name) == getpid()) continue;
        snprintf(path, sizeof path, "/proc/%s/fd", process->d_name);
        DIR *own = opendir(path);
        for (struct dirent *fd; !found && own && (fd = readdir(own));) {
            snprintf(path, sizeof path, "/proc/%s/fd/%s", process->d_name, fd->d_name);
            ssize_t size = readlink(path, link, sizeof link - 1);
            link[size > 0 ? size : 0] = 0;
            if (strcmp(link, NODE)) continue;
            long at = 0;
            snprintf(path, sizeof path, "/proc/%s/fdinfo/%s", process->d_name, fd->d_name);
            FILE *info = fopen(path, "r");
            if (info && fgets(line, sizeof line, info)) sscanf(line, "pos: %ld", &at);
            if (info) fclose(info);
            found = at == number;
        }
        if (own) closedir(own);
    }
    closedir(all);
    return found;
}
// How much of the card's and of the computer's memory all buffers take.
static void usage(uint64_t used[2])
{
    used[0] = used[1] = 0;
    for (int i = 1; has_limits && i <= count_clients; i++) if (clients[i] == c || is_open(i))
        for (int k = 1; k < BOS; k++) if (clients[i]->bo[k]) used[!clients[i]->bo[k]->is_there] += clients[i]->bo[k]->size;
}
// Find room for a new buffer. 0, or an error.
static int find_room(struct bo *bo)
{
    uint64_t used[2];
    if (!has_limits) { bo->is_there = !!(bo->domains & AMDGPU_GEM_DOMAIN_VRAM); return 0; }
    usage(used);
    if (bo->domains & AMDGPU_GEM_DOMAIN_VRAM) {
        for (int k = 1; bo->domains == AMDGPU_GEM_DOMAIN_VRAM && !is_stuck && k < BOS && used[0] + bo->size > most_card; k++) {
            struct bo *old = c->bo[k];
            if (!old || !old->is_there || used[1] + old->size > most_shared) continue;
            old->is_there = 0;
            used[0] -= old->size, used[1] += old->size;
        }
        if (used[0] + bo->size <= most_card) { bo->is_there = 1; return 0; }
        bo->domains |= AMDGPU_GEM_DOMAIN_GTT;
    }
    return used[1] + bo->size <= most_shared ? 0 : ENOMEM;
}
// Who has the file with this number: descriptors of others, card files, and the buffer itself.
static uint64_t count_holders(ino_t number)
{
    struct bo *bo = of_number(number);
    uint64_t count = 1;
    for (int i = 1; i <= count_clients; i++) if (!kill(clients[i]->pid, 0) || errno == EPERM)
        for (int k = 1; bo && k < BOS; k++) count += clients[i]->bo[k] == bo && clients[i]->named[k];
    DIR *all = opendir("/proc");
    for (struct dirent *process; (process = readdir(all));) {
        char path[600], link[64];
        if (!atoi(process->d_name) || atoi(process->d_name) == getpid()) continue;
        snprintf(path, sizeof path, "/proc/%s/fd", process->d_name);
        DIR *own = opendir(path);
        for (struct dirent *fd; own && (fd = readdir(own));) {
            struct stat it;
            snprintf(path, sizeof path, "/proc/%s/fd/%s", process->d_name, fd->d_name);
            ssize_t size = readlink(path, link, sizeof link - 1);
            link[size > 0 ? size : 0] = 0;
            count += strstr(link, PICTURE) && !stat(path, &it) && it.st_ino == number;
        }
        if (own) closedir(own);
    }
    closedir(all);
    return count;
}

static int submit(union drm_amdgpu_cs *cs)
{
    uint32_t id = cs->in.ctx_id, engine = 0, ring = 0;
    if (id >= CTXS || !c->ctx[id].is) return EINVAL;
    struct drm_amdgpu_cs_chunk_ib ib = { 0 };
    uint64_t user = 0;
    int error, has = 0;
    for (int go = 0; go < 2; go++) for (uint32_t i = 0; i < cs->in.num_chunks; i++) {
        uint64_t where;
        struct drm_amdgpu_cs_chunk chunk;
        if (get(&where, cs->in.chunks + i * 8, 8) || get(&chunk, where, sizeof chunk)) return EFAULT;
        if (chunk.chunk_id == AMDGPU_CHUNK_ID_IB && !go) {
            if (get(&ib, chunk.chunk_data, sizeof ib)) return EFAULT;
            engine = ib.ip_type; ring = ib.ring; has = 1;
            if (engine > 2 || ring >= (uint32_t[]){ 1, 4, 2 }[engine]) return EINVAL;
            if (no_work && (error = commands(engine, ib.va_start, ib.ib_bytes))) return error;
        } else if (chunk.chunk_id == AMDGPU_CHUNK_ID_FENCE && !go) {
            struct drm_amdgpu_cs_chunk_fence it;
            if (get(&it, chunk.chunk_data, sizeof it)) return EFAULT;
            BO(it.handle);
            if (bo->lent || bo->size != 4096 || bo->domains != AMDGPU_GEM_DOMAIN_GTT || it.offset + 8 > bo->size) return EINVAL;
            user = (uintptr_t)memory + bo->at + it.offset;
        } else if (chunk.chunk_id == AMDGPU_CHUNK_ID_BO_HANDLES && !go) {
            struct drm_amdgpu_bo_list_in list;
            if (get(&list, chunk.chunk_data, sizeof list)) return EFAULT;
            for (uint32_t k = 0; k < list.bo_number; k++) {
                struct drm_amdgpu_bo_list_entry entry;
                if (get(&entry, list.bo_info_ptr + k * sizeof entry, sizeof entry)) return EFAULT;
                BO(entry.bo_handle); (void)bo;
            }
        } else if (chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_IN || chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_OUT) {
            for (uint32_t k = 0; k < chunk.length_dw; k++) {
                struct sync *sync;
                if ((error = find_sync(chunk.chunk_data, k, &sync))) return error;
                if (chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_IN) { if (!go && !sync->given) { fprintf(stderr, "card-fake: work waits for an empty syncobj\n"); return EINVAL; } }
                else if (go) { sync->given = 1; sync->point = 0; }
            }
        } else if (chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_WAIT || chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_SIGNAL) {
            int waits = chunk.chunk_id == AMDGPU_CHUNK_ID_SYNCOBJ_TIMELINE_WAIT;
            if (waits == go) continue;
            for (uint32_t k = 0; k < chunk.length_dw * 4 / sizeof(struct drm_amdgpu_cs_chunk_syncobj); k++) {
                struct drm_amdgpu_cs_chunk_syncobj it;
                struct sync *sync;
                if (get(&it, chunk.chunk_data + k * sizeof it, sizeof it)) return EFAULT;
                if ((error = find_sync(chunk.chunk_data + k * sizeof it, 0, &sync))) return error;
                if (waits && (!sync->given || sync->point < it.point)) {
                    fprintf(stderr, "card-fake: work waits for point %llu of %u, which is at %llu\n", (unsigned long long)it.point, it.handle, (unsigned long long)sync->point);
                    return EINVAL;
                }
                if (!waits) { // not in order: the kernel would answer 0 from then on
                    if (it.point && it.point <= sync->point) { fprintf(stderr, "card-fake: a point that is past\n"); faults++; }
                    sync->given = 1;
                    sync->point = it.point;
                }
            }
        }
        if (!go && i + 1 == cs->in.num_chunks) {
            if (!has) return EINVAL;
            if (!no_work && (error = commands(engine, ib.va_start, ib.ib_bytes))) return error;
        }
    }
    uint64_t number = c->ctx[id].next[engine][ring]++;
    if (user) *(volatile uint64_t *)user = number;
    cs->out.handle = number;
    return 0;
}

// `file`: goes to the program as a new descriptor of its own. `is_ours` if it stays here too.
static int run(unsigned long request, void *argument, int *file, int *is_ours)
{
    int error;
    switch (request & 0xff) {
    case 0x09: { // GEM_CLOSE
        struct drm_gem_close *it = argument;
        if (it->handle >= BOS || !c->bo[it->handle]) return EINVAL;
        for (int i = c->maps; i-- > 0;) if (c->map[i].bo == it->handle) remove_map(i);
        leave(c->bo[it->handle]);
        c->bo[it->handle] = 0;
        c->named[it->handle] = 0;
        return 0;
    }
    case 0x00: { // DRM_VERSION
        struct { int major, minor, patch, pad; uint64_t name_len, name, date_len, date, desc_len, desc; } *it = argument;
        it->major = 3; it->minor = 64; it->patch = 0;
        if (it->name_len >= 6 && it->name && put(it->name, "amdgpu", 6)) return EFAULT;
        it->name_len = 6; it->date_len = it->desc_len = 0;
        return 0;
    }
    case 0x0c: { struct drm_get_cap *it = argument; it->value = it->capability == DRM_CAP_PRIME ? 3 : 1; return 0; }
    case 0x2d: { struct drm_prime_handle *it = argument;
        if (it->flags & ~(uint32_t)(O_CLOEXEC | O_RDWR)) return EINVAL;
        BO(it->handle);
        if (bo->flags & AMDGPU_GEM_CREATE_VM_ALWAYS_VALID) return EPERM;
        if (bo->lent) return EPERM;
        if (!bo->number) {
            if (count_exported == 1 << 16) return ENOMEM;
            bo->file = memfd_create(PICTURE, MFD_CLOEXEC);
            bo->number = number_of(bo->file);
            exported[count_exported++] = bo;
        }
        c->named[it->handle] = 1;
        *file = bo->file; *is_ours = 1; return 0; }
    case 0x2e: { struct drm_prime_handle *it = argument;
        struct bo *bo = of_number(number_in_program(it->fd));
        if (!bo) return EINVAL;
        int n = 1;
        while (n < BOS && c->bo[n] != bo) n++;
        if (n == BOS) { if ((n = LOWEST(bo[i], BOS)) == BOS) return ENOMEM; hold(bo); }
        c->bo[n] = bo; c->named[n] = 1; it->handle = n; return 0; }
    case 0x40 + DRM_AMDGPU_GEM_CREATE: {
        union drm_amdgpu_gem_create *it = argument;
        // Memory of the computer, the card or both: the special areas are not here, nor encrypted memory.
        if (it->in.domain_flags & ~SETTABLE || it->in.domain_flags & AMDGPU_GEM_CREATE_ENCRYPTED || !it->in.domains || it->in.domains & ~7ull)
            return EINVAL;
        int n = LOWEST(bo[i], BOS);
        if (n == BOS || !it->in.bo_size || it->in.bo_size > ALL) return ENOMEM;
        struct bo *bo = malloc(sizeof *bo);
        *bo = (struct bo){ .size = (it->in.bo_size + 4095) & ~4095ull, .align = it->in.alignment, .domains = it->in.domains, .at = fresh,
            // The kernel takes the first flag for a hint, and sets it when the processor touches the buffer.
            .flags = (it->in.domain_flags & ~(uint64_t)AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED) | AMDGPU_GEM_CREATE_VRAM_CLEARED };
        if ((error = find_room(bo))) { free(bo); return error; }
        c->bo[n] = bo;
        // With room between two, for what is before each, and so that none seems to go on in the next.
        fresh += (bo->size + PAGE + 0xffff) & ~0xffffull;
        if (fresh > ALL) { c->bo[n] = 0; return ENOMEM; }
        *HEAD(bo) = (struct head){ .magic = MAGIC, .size = bo->size, .is_closed = !!(bo->flags & AMDGPU_GEM_CREATE_NO_CPU_ACCESS) };
        hold(bo);
        it->out.handle = n;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_USERPTR: {
        struct drm_amdgpu_gem_userptr *it = argument;
        if ((error = may_lend(it->addr, it->size, it->flags))) return error;
        int n = LOWEST(bo[i], BOS);
        if (n == BOS) return ENOMEM;
        c->bo[n] = malloc(sizeof(struct bo));
        *c->bo[n] = (struct bo){ .lent = 1, .size = it->size, .domains = 2, .at = it->addr };
        uint64_t used[2];
        usage(used);
        if (used[1] > most_shared) { free(c->bo[n]); c->bo[n] = 0; return ENOMEM; }
        it->handle = n;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_MMAP: {
        union drm_amdgpu_gem_mmap *it = argument;
        BO(it->in.handle);
        if (bo->lent || bo->flags & AMDGPU_GEM_CREATE_NO_CPU_ACCESS) return EPERM;
        bo->flags |= AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED;
        it->out.addr_ptr = bo->at;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_WAIT_IDLE: { union drm_amdgpu_gem_wait_idle *it = argument; BO(it->in.handle); (void)bo; memset(it, 0, sizeof *it); return 0; }
    case 0x40 + DRM_AMDGPU_GEM_METADATA: {
        struct drm_amdgpu_gem_metadata *it = argument;
        BO(it->handle);
        if (it->op == AMDGPU_GEM_METADATA_OP_GET_METADATA) it->data = *(typeof(it->data) *)&bo->meta.data;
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
        struct drm_amdgpu_gem_op *it = argument;
        if (it->padding) return EINVAL;
        BO(it->handle);
        if (it->op == AMDGPU_GEM_OP_GET_GEM_CREATE_INFO) {
            struct drm_amdgpu_gem_create_in made = { bo->size, bo->align, bo->domains, bo->flags };
            return put(it->value, &made, sizeof made);
        }
        if (it->op == AMDGPU_GEM_OP_GET_MAPPING_INFO) {
            uint32_t n = 0;
            for (int i = 0; i < c->maps; i++) if (c->map[i].bo == it->handle) {
                struct { uint64_t addr, size, offset, flags; } entry = { c->map[i].addr, c->map[i].size, c->map[i].offset, c->map[i].flags };
                if (n < it->num_entries && put(it->value + n * sizeof entry, &entry, sizeof entry)) return EFAULT;
                n++;
            }
            it->num_entries = n;
            return 0;
        }
        if (it->op != AMDGPU_GEM_OP_SET_PLACEMENT) return EINVAL;
        if (bo->lent) return EPERM;
        bo->domains = it->value & 7;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_LIST_HANDLES: {
        struct { uint64_t entries; uint32_t count, pad; } *it = argument;
        uint32_t n = 0;
        for (uint32_t i = 1; i < BOS; i++) if (c->bo[i]) {
            struct bo *bo = c->bo[i];
            struct { uint32_t handle, flags; uint64_t size, domains, flags_of, align; } entry = { i, 0, bo->size, bo->domains, bo->flags, bo->align };
            if (n < it->count && put(it->entries + n * sizeof entry, &entry, sizeof entry)) return EFAULT;
            n++;
        }
        it->count = n;
        return 0;
    }
    case 0x40 + DRM_AMDGPU_GEM_VA: {
        struct drm_amdgpu_gem_va *it = argument;
        uint64_t end = it->va_address + it->map_size;
        if (it->va_address < 65536 || it->va_address % 4096 || it->map_size % 4096 || it->offset_in_bo % 4096) return EINVAL;
        if (it->operation != AMDGPU_VA_OP_UNMAP && (!it->map_size || end < it->va_address)) return EINVAL;
        if (it->va_address >= 0x800000000000ull && it->va_address < DEV_HIGH) return EINVAL;
        if (it->flags & ~(uint32_t)ALL_VM_FLAGS && it->flags & ~(uint32_t)PRT_FLAGS) return EINVAL;
        if (it->operation < AMDGPU_VA_OP_MAP || it->operation > AMDGPU_VA_OP_REPLACE) return EINVAL;
        // The kernel keeps the last pieces for itself.
        if ((end & 0xffffffffffffull) > (1ull << 48) - (4ull << 20) - 65536 || (it->va_address < DEV_HIGH && end > 0x800000000000ull)) return EINVAL;
        if (it->operation == AMDGPU_VA_OP_CLEAR) { clear(it->va_address, it->map_size); return 0; }
        uint32_t handle = it->flags & AMDGPU_VM_PAGE_PRT ? 0 : it->handle;
        if (!(it->flags & AMDGPU_VM_PAGE_PRT)) {
            BO(handle);
            uint64_t last;
            if (__builtin_add_overflow(it->offset_in_bo, it->map_size, &last) || last > bo->size) return EINVAL;
        }
        if (it->operation == AMDGPU_VA_OP_UNMAP) {
            for (int i = 0; i < c->maps; i++) if (c->map[i].bo == handle && c->map[i].addr == it->va_address) return remove_map(i);
            return ENOENT;
        }
        if (it->operation == AMDGPU_VA_OP_REPLACE) clear(it->va_address, it->map_size);
        else if (hits(it->va_address, it->map_size) >= 0) { fprintf(stderr, "card-fake: %#llx is taken\n", (unsigned long long)it->va_address); return EINVAL; }
        return add_map(it->va_address, it->map_size, it->offset_in_bo, handle, it->flags);
    }
    case 0x40 + DRM_AMDGPU_CTX: {
        union drm_amdgpu_ctx *it = argument;
        uint32_t id = it->in.ctx_id;
        if (it->in.op == AMDGPU_CTX_OP_ALLOC_CTX) {
            if (it->in.flags) return EINVAL;
            // Rights that nobody here has. Any other number stands for the normal one.
            if (it->in.priority == AMDGPU_CTX_PRIORITY_HIGH || it->in.priority == AMDGPU_CTX_PRIORITY_VERY_HIGH) return EACCES;
            id = LOWEST(ctx[i].is, CTXS);
            if (id == CTXS) return ENOMEM;
            c->ctx[id].is = 1;
            for (int i = 0; i < 12; i++) c->ctx[id].next[i / 4][i % 4] = 1;
            it->out.alloc.ctx_id = id;
            return 0;
        }
        if (!id || id >= CTXS || !c->ctx[id].is) return EINVAL;
        if (it->in.op == AMDGPU_CTX_OP_FREE_CTX) c->ctx[id].is = 0;
        memset(it, 0, sizeof *it);
        return 0;
    }
    case 0x40 + DRM_AMDGPU_CS: return submit(argument);
    case 0x40 + DRM_AMDGPU_WAIT_CS: {
        union drm_amdgpu_wait_cs *it = argument;
        uint32_t id = it->in.ctx_id, engine = it->in.ip_type, ring = it->in.ring;
        if (!id || id >= CTXS || !c->ctx[id].is || engine > 2 || ring >= (uint32_t[]){ 1, 4, 2 }[engine]) return EINVAL;
        if (it->in.handle >= c->ctx[id].next[engine][ring]) return EINVAL;
        memset(it, 0, sizeof *it);
        return 0;
    }
    case 0x40 + DRM_AMDGPU_INFO: {
        struct drm_amdgpu_info *it = argument;
        char all[1024] = { 0 };
        if (answers) {
            struct { struct drm_amdgpu_info ask; uint32_t error, size; char data[2048]; } one;
            rewind(answers);
            while (fread(&one, sizeof one, 1, answers) == 1)
                if (one.ask.return_size == it->return_size && !memcmp(&one.ask.query, &it->query, sizeof *it - 12))
                    return one.error ? (int)one.error : put(it->return_pointer, one.data, one.size);
            // Asked for with another size: the kernel gives as much as it has and there is room for.
            rewind(answers);
            while (fread(&one, sizeof one, 1, answers) == 1)
                if (!one.error && !memcmp(&one.ask.query, &it->query, sizeof *it - 12))
                    return put(it->return_pointer, one.data, one.size < it->return_size ? one.size : it->return_size);
            fprintf(stderr, "card-fake: asks");
            for (size_t i = 8; i < sizeof *it; i += 4) fprintf(stderr, " %x", *(uint32_t *)((char *)it + i));
            fprintf(stderr, "\n");
            return EINVAL;
        }
        if (it->query == AMDGPU_INFO_DEV_INFO) {
            struct drm_amdgpu_info_device *about = (void *)all;
            about->family = AMDGPU_FAMILY_GC_12_0_0;
            about->virtual_address_offset = 65536;
            about->virtual_address_max = 0x800000000000ull;
            about->high_va_offset = DEV_HIGH;
        } else if (it->query == AMDGPU_INFO_HW_IP_INFO) {
            struct drm_amdgpu_info_hw_ip *engine = (void *)all;
            engine->hw_ip_version_major = it->query_hw_ip.type == 2 ? 7 : 12;
            engine->available_rings = 3;
        } else if (it->query == AMDGPU_INFO_MEMORY) {
            uint64_t *memory = (void *)all;
            uint64_t used[2];
            usage(used);
            memory[0] = memory[1] = most_card, memory[2] = used[0];
            memory[8] = memory[9] = most_shared, memory[10] = used[1];
        } else return EINVAL;
        return put(it->return_pointer, all, it->return_size < sizeof all ? it->return_size : sizeof all);
    }
    case 0xbf: {
        struct drm_syncobj_create *it = argument;
        if (it->flags & ~(uint32_t)DRM_SYNCOBJ_CREATE_SIGNALED) return EINVAL;
        int n = LOWEST(sync[i], SYNCS);
        if (n == SYNCS) return ENOMEM;
        c->sync[n] = malloc(sizeof(struct sync));
        *c->sync[n] = (struct sync){ it->flags & 1, 0 };
        it->handle = n;
        return 0;
    }
    case 0xc0: { struct drm_syncobj_destroy *it = argument;
        if (it->pad || !it->handle || it->handle >= SYNCS || !c->sync[it->handle]) return EINVAL;
        c->sync[it->handle] = 0; return 0; }
    case 0xc1: { struct drm_syncobj_handle *it = argument;
        // The point, which comes after the rest, is for a timeline's sync file only.
        if (it->pad || it->flags & ~3u || (!(it->flags & 2) && *(uint64_t *)((char *)argument + 16))) return EINVAL;
        if (!it->handle || it->handle >= SYNCS || !c->sync[it->handle]) return EINVAL;
        if (it->flags & 1 && !c->sync[it->handle]->given) return EINVAL;
        *file = memfd_create(it->flags & 1 ? SYNC_FILE : SYNC, MFD_CLOEXEC);
        if (!(it->flags & 1)) files[count_files++ % (1 << 16)] = (struct file){ number_of(*file), c->sync[it->handle] };
        return 0; }
    case 0xc2: { struct drm_syncobj_handle *it = argument;
        if (it->pad || it->flags & ~3u || (!(it->flags & 2) && *(uint64_t *)((char *)argument + 16))) return EINVAL;
        ino_t number = number_in_program(it->fd);
        if (it->flags & 1) { if (it->handle >= SYNCS || !c->sync[it->handle]) return ENOENT; c->sync[it->handle]->given = 1; return 0; }
        for (int i = 0; number && i < count_files && i < 1 << 16; i++) if (files[i].number == number) {
            int n = LOWEST(sync[i], SYNCS);
            if (n == SYNCS) return ENOMEM;
            c->sync[n] = files[i].sync;
            it->handle = n;
            return 0;
        }
        return EINVAL; }
    case 0xc3: case 0xca: { // both have the handles first
        int timeline = (request & 0xff) == 0xca;
        struct drm_syncobj_wait *one = argument;
        struct drm_syncobj_timeline_wait *more = argument;
        uint32_t count = timeline ? more->count_handles : one->count_handles;
        if ((timeline ? more->flags : one->flags) & ~(timeline ? 15u : 11u)) return EINVAL;
        for (uint32_t i = 0; i < count; i++) {
            struct sync *sync; uint64_t point = 0;
            if ((error = find_sync(one->handles, i, &sync))) return error;
            if (timeline && get(&point, more->points + i * 8, 8)) return EFAULT;
            if (!sync->given) return (timeline ? more->flags : one->flags) & DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT ? ETIME : EINVAL;
            if (point > sync->point) return ETIME;
        }
        return 0;
    }
    case 0xc4: case 0xc5: {
        struct drm_syncobj_array *it = argument;
        if (it->pad || !it->count_handles) return EINVAL;
        for (uint32_t i = 0; i < it->count_handles; i++) {
            struct sync *sync;
            if ((error = find_sync(it->handles, i, &sync))) return error;
            sync->given = (request & 0xff) == 0xc5;
            sync->point = 0;
        }
        return 0;
    }
    case 0xcc: {
        struct drm_syncobj_transfer *it = argument;
        if (it->pad) return EINVAL;
        if (it->src_handle >= SYNCS || it->dst_handle >= SYNCS || !c->sync[it->src_handle] || !c->sync[it->dst_handle]) return ENOENT;
        if (!c->sync[it->src_handle]->given || c->sync[it->src_handle]->point < it->src_point) return EINVAL;
        c->sync[it->dst_handle]->given = 1; c->sync[it->dst_handle]->point = it->dst_point;
        return 0;
    }
    case 0xcb: case 0xcd: {
        struct drm_syncobj_timeline_array *it = argument;
        if (!it->count_handles || it->flags & ~((request & 0xff) == 0xcb ? 1u : 0u)) return EINVAL;
        for (uint32_t i = 0; i < it->count_handles; i++) {
            struct sync *sync;
            if ((error = find_sync(it->handles, i, &sync))) return error;
            if ((request & 0xff) == 0xcb) { if (put(it->points + i * 8, &sync->point, 8)) return EFAULT; }
            else if (sync->given = 1, get(&sync->point, it->points + i * 8, 8)) return EFAULT;
        }
        return 0;
    }
    }
    fprintf(stderr, "card-fake: unknown call %#lx\n", request);
    return EINVAL;
}

// One call for the card, of whoever asks.
static void serve(const struct ask *it, struct answer *answer, char argument[1024], int *file, int *is_ours)
{
    pid = it->pid;
    answer->client = us = has_file(it->fd);
    c = clients[answer->client];
    if (!c) { answer->error = EBADF; return; }
    if (it->request == WHO) return;
    size_t size = it->request >> 16 & 0x3fff;
    answer->error = size > 1024 ? EINVAL : get(argument, it->argument, size);
    if (!answer->error) answer->error = run(it->request, argument, file, is_ours);
    if (no_work && (answer->error || getenv("CARD_FAKE_ALL"))) fprintf(stderr, "card-fake: call %#lx: %d\n", it->request & 0xff, answer->error);
}
static int is_node_of(int process, int fd)
{
    char path[64], link[64];
    snprintf(path, sizeof path, "/proc/%d/fd/%d", process, fd);
    ssize_t size = readlink(path, link, sizeof link - 1);
    link[size > 0 ? size : 0] = 0;
    return !strcmp(link, NODE);
}
// A call that a program has made without the library.
static void serve_caught(int listener)
{
    struct seccomp_notif it = { 0 };
    if (ioctl(listener, SECCOMP_IOCTL_NOTIF_RECV, &it)) return;
    struct seccomp_notif_resp back = { .id = it.id };
    char path[64], line[200], argument[1024] = { 0 };
    int process = it.pid, file = -1, is_ours = 0;
    snprintf(path, sizeof path, "/proc/%d/status", it.pid);
    FILE *status = fopen(path, "r");
    while (status && fgets(line, sizeof line, status)) sscanf(line, "Tgid: %d", &process);
    if (status) fclose(status);
    if (!is_node_of(process, it.data.args[0])) back.flags = SECCOMP_USER_NOTIF_FLAG_CONTINUE;
    else {
        struct ask ask = { process, it.data.args[0], it.data.args[1], it.data.args[2] };
        struct answer answer = { 0 };
        serve(&ask, &answer, argument, &file, &is_ours);
        if (file >= 0) {
            struct seccomp_notif_addfd add = { .id = it.id, .srcfd = file, .newfd_flags = O_CLOEXEC };
            *(int *)(argument + AT_FD) = ioctl(listener, SECCOMP_IOCTL_NOTIF_ADDFD, &add);
            if (!is_ours) close(file);
        }
        if (ask.request >> 31 & 1 && !answer.error) answer.error = put(ask.argument, argument, ask.request >> 16 & 0x3fff);
        back.error = -answer.error;
    }
    ioctl(listener, SECCOMP_IOCTL_NOTIF_SEND, &back);
}

int main(int count, char **args)
{
    // card-fake [ANSWERS]
    if (count > 1) { no_work = 1; answers = fopen(args[1], "rb"); if (!answers) { perror(args[1]); return 1; } }
    const char *card = getenv("CARD_FAKE_VRAM"), *shared = getenv("CARD_FAKE_GTT");
    if (card) has_limits = 1, most_card = strtoull(card, 0, 10) << 20;
    if (shared) has_limits = 1, most_shared = strtoull(shared, 0, 10) << 20;
    signal(SIGUSR1, get_stuck);
    // It has the file of each buffer that was ever shared.
    struct rlimit most;
    getrlimit(RLIMIT_NOFILE, &most);
    most.rlim_cur = most.rlim_max;
    setrlimit(RLIMIT_NOFILE, &most);
    struct sockaddr_un here = { AF_UNIX, SOCKET };
    unlink(NODE);
    int fd = open(NODE, O_RDWR | O_CREAT, 0666);
    if (fd < 0 || ftruncate(fd, ALL)) { perror(NODE); return 1; }
    memory = mmap(0, ALL, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_NORESERVE, fd, 0);
    close(fd);
    unlink(SOCKET);
    int door = socket(AF_UNIX, SOCK_SEQPACKET, 0);
    if (memory == MAP_FAILED || bind(door, (void *)&here, sizeof here) || listen(door, 64)) { perror("card-fake"); return 1; }
    fprintf(stderr, "card-fake: ready\n");
    // A program can be stopped between its call and its question: the others go on.
    struct pollfd open[256] = { { door, POLLIN, 0 } };
    char is_listener[256] = { 0 };
    int count_open = 1;
    for (int line; poll(open, count_open, -1) > 0 || errno == EINTR; close(line)) {
        if (open[0].revents && count_open < 256 && (line = accept(door, 0, 0)) >= 0) { is_listener[count_open] = 0; open[count_open++] = (struct pollfd){ line, POLLIN, 0 }; }
        int at = 1;
        while (at < count_open && !open[at].revents) at++;
        line = -1; // close(-1) does nothing
        if (at == count_open) continue;
        if (is_listener[at]) {
            if (open[at].revents & POLLIN) { serve_caught(open[at].fd); continue; }
            line = open[at].fd; // nobody is left
            open[at] = open[--count_open];
            is_listener[at] = is_listener[count_open];
            continue;
        }
        line = open[at].fd;
        open[at] = open[--count_open];
        is_listener[at] = is_listener[count_open];
        struct ask it;
        struct answer answer = { 0 };
        int file, is_ours = 0;
        if (receive_with(line, &it, sizeof it, &file, 0) != sizeof it) { perror("card-fake: no question"); continue; }
        if (it.request == CATCH) {
            open[count_open] = (struct pollfd){ file, POLLIN, 0 };
            is_listener[count_open++] = 1;
            send(line, &answer, sizeof answer, MSG_NOSIGNAL);
            continue;
        }
        if (it.request == END) { fprintf(stderr, "card-fake: %d files, %u faults\n", count_clients, faults); return !!faults; }
        char argument[1024] = { 0 };
        if (it.request == COUNT) {
            pid = it.pid;
            answer.client = count_holders(number_in_program(it.fd));
        } else {
            serve(&it, &answer, argument, &file, &is_ours);
            if (it.request >> 31 & 1 && !answer.error) answer.error = put(it.argument, argument, it.request >> 16 & 0x3fff);
        }
        answer.has_file = file >= 0;
        if (send_with(line, &answer, sizeof answer, file) < 0) fprintf(stderr, "card-fake: no answer to %#lx of %d with file %d: %s\n", (unsigned long)it.request, it.pid, file, strerror(errno));
        if (file >= 0 && !is_ours) close(file);
    }
    return 1;
}
#endif
