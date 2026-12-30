// Real kernel, no work for any card: threads that are parked in the kernel, waiting for work
// that nobody has submitted yet (as DXVK's and vkd3d-proton's fence threads), while the
// card file under their descriptor is replaced as `anew` does it. parked NODE same|new
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <drm/drm.h>
#define DIE(x) do { perror(x); exit(3); } while (0)
struct shared { int tid[3]; };
static int fd, event; static uint32_t line; static const char *node;
static volatile int woke[3], error[3];
static uint64_t in(double s) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec + (uint64_t)(s * 1e9); }
static uint32_t make(int f) { struct drm_syncobj_create it = { 0 }; if (ioctl(f, DRM_IOCTL_SYNCOBJ_CREATE, &it)) DIE("create"); return it.handle; }
static void reach(int f, uint32_t h, uint64_t p) { struct drm_syncobj_timeline_array it = { (uintptr_t)&h, (uintptr_t)&p, 1, 0 }; if (ioctl(f, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &it)) DIE("signal"); }
static uint32_t set_up(int f) { make(f); make(f); uint32_t h = make(f); reach(f, h, 100); return h; }
static int tids[3];
static void *waiter(void *arg)
{
    long who = (long)arg; uint64_t p = 101 + who;
    tids[who] = syscall(SYS_gettid);
    uint32_t flags[3] = { DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT, DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT | DRM_SYNCOBJ_WAIT_FLAGS_WAIT_ALL, DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE | DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT };
    struct drm_syncobj_timeline_wait it = { .handles = (uintptr_t)&line, .points = (uintptr_t)&p, .timeout_nsec = in(6), .count_handles = 1, .flags = flags[who] };
    int r = ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &it); // on purpose no loop
    error[who] = r ? errno : 0; woke[who] = 1; return 0;
}
int main(int n, char **a)
{
    node = a[1]; int new = !strcmp(a[2], "new"), to[2], from[2];
    if (pipe(to) || pipe(from)) DIE("pipe");
    pid_t child = fork();
    if (!child) {
        char c; fd = open(node, O_RDWR | O_CLOEXEC); if (fd < 0) DIE(node);
        line = set_up(fd); event = eventfd(0, EFD_NONBLOCK);
        struct drm_syncobj_eventfd e = { line, 0, 101, event, 0 };
        int has_event = !ioctl(fd, DRM_IOCTL_SYNCOBJ_EVENTFD, &e);
        pthread_t t[3]; for (long i = 0; i < 3; i++) pthread_create(&t[i], 0, waiter, (void *)i);
        usleep(100000); write(from[1], tids, sizeof tids); read(to[0], &c, 1);
        if (new) { // the waiters stand still now
            int f = open(node, O_RDWR | O_CLOEXEC); if (f < 0) DIE(node);
            if (set_up(f) != line) { printf("another number\n"); _exit(3); }
            if (dup3(f, fd, O_CLOEXEC) < 0) DIE("dup3"); close(f);
        }
        write(from[1], "x", 1); read(to[0], &c, 1); usleep(200000);
        int early = woke[0] + woke[1] + woke[2];
        reach(fd, line, 103);
        for (int i = 0; i < 3; i++) pthread_join(t[i], 0);
        uint64_t v = 0; int told = read(event, &v, 8) == 8;
        printf("%s: early %d, waits %d %d %d, eventfd %s\n", a[2], early, error[0], error[1], error[2], !has_event ? "unsupported" : told ? "told" : "NOT told");
        fflush(stdout); _exit(early || error[0] || error[1] || error[2]);
    }
    int t[3]; char c; long inside = 0; if (read(from[0], t, sizeof t) != sizeof t) return 3;
    for (int i = 0; i < 3; i++) {
        int s; if (ptrace(PTRACE_SEIZE, t[i], 0, 0) || ptrace(PTRACE_INTERRUPT, t[i], 0, 0)) DIE("ptrace");
        waitpid(t[i], &s, __WALL);
        struct user_regs_struct r; ptrace(PTRACE_GETREGS, t[i], 0, &r); inside += (long)r.rax == -512 || (long)r.rax == -516;
    }
    write(to[1], "g", 1); read(from[0], &c, 1);
    for (int i = 0; i < 3; i++) ptrace(PTRACE_DETACH, t[i], 0, 0);
    write(to[1], "g", 1);
    int s; waitpid(child, &s, 0);
    printf("stopped inside the wait: %ld of 3, status %d\n", inside, WEXITSTATUS(s));
    return WEXITSTATUS(s) || inside != 3;
}
