/* A game that is a Linux program, for tests/overlay_native.py: a window of
 * Wayland's or of X11, without a toolkit. It writes to LOG what it gets, in the
 * form of game.c: the time in ms, what it is, and a value.
 *
 *     native wayland|x11 LOG WIDTHxHEIGHT|full TITLE [-- PROGRAM ...]
 *
 * It reads the keyboard from its window and every gamepad from its event device,
 * as such games do. When it is asked to close its window it says so and ends, or
 * stays if LOG.stays is there. On SIGUSR1 it starts PROGRAM.
 *
 *     native context SOCKET PROGRAM ...
 *
 * runs PROGRAM beside a socket where a sandbox gets a Wayland connection of its
 * own (security-context-v1). */
#define _GNU_SOURCE
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include "security-context-v1-client-protocol.h"
#include "xdg-shell-client-protocol.h"

#define PADS 16

static FILE *out;
static const char *stays;
static char **program;
static volatile sig_atomic_t asked;
static struct {
    int fd, number;
} pads[PADS];

static void say(const char *kind, const char *format, ...)
{
    struct timespec now;
    va_list values;
    clock_gettime(CLOCK_MONOTONIC, &now);
    fprintf(out, "%lld %s ", now.tv_sec * 1000LL + now.tv_nsec / 1000000, kind);
    va_start(values, format);
    vfprintf(out, format, values);
    va_end(values);
    fputc('\n', out);
    fflush(out);
}

static void fail(const char *what)
{
    fprintf(stderr, "native: %s: %s\n", what, strerror(errno));
    exit(1);
}

static void on_signal(int number)
{
    (void)number;
    asked = 1;
}

static void start_program(void)
{
    asked = 0;
    if (!program || fork())
        return;
    execvp(program[0], program);
    fail(program[0]);
}

static void close_asked(void)
{
    say("close", "asked");
    if (access(stays, F_OK))
        exit(0);
}

/* New ones too: a pad can come later. */
static void find_pads(void)
{
    for (int number = 0; number < 256; number++) {
        char path[64];
        unsigned char keys[KEY_MAX / 8 + 1] = {0};
        int at = -1, fd;
        for (int i = 0; i < PADS; i++) {
            if (pads[i].fd > 0 && pads[i].number == number)
                at = -2;
            else if (pads[i].fd <= 0 && at == -1)
                at = i;
        }
        if (at < 0)
            continue;
        snprintf(path, sizeof path, "/dev/input/event%d", number);
        fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0)
            continue;
        if (ioctl(fd, EVIOCGBIT(EV_KEY, sizeof keys), keys) < 0 || !(keys[BTN_SOUTH / 8] & 1 << BTN_SOUTH % 8)) {
            close(fd);
            continue;
        }
        pads[at].fd = fd;
        pads[at].number = number;
        say("pad-there", "%d", number);
    }
}

static void read_pads(void)
{
    struct input_event event;
    for (int i = 0; i < PADS; i++) {
        ssize_t got;
        if (pads[i].fd <= 0)
            continue;
        while ((got = read(pads[i].fd, &event, sizeof event)) == sizeof event)
            if (event.type != EV_SYN)
                say("pad", "%d %d %d", event.type, event.code, event.value);
        if (got < 0 && errno != EAGAIN) {
            close(pads[i].fd);
            pads[i].fd = 0;
        }
    }
}

/* Waits for the window's connection, a pad or a signal. */
static void wait_for(int fd)
{
    static int rounds;
    struct pollfd files[PADS + 1] = {{.fd = fd, .events = POLLIN}};
    for (int i = 0; i < PADS; i++) {
        files[i + 1].fd = pads[i].fd > 0 ? pads[i].fd : -1;
        files[i + 1].events = POLLIN;
    }
    poll(files, PADS + 1, 20);
    if (rounds++ % 50 == 0)
        find_pads();
    read_pads();
    if (asked)
        start_program();
    while (waitpid(-1, NULL, WNOHANG) > 0)
        ;
}

/* Wayland. */

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct xdg_wm_base *shell;
static struct wp_security_context_manager_v1 *contexts;
static struct wl_surface *surface;
static int width, height, full, drawn;

static void draw(void)
{
    int stride = width * 4, size = stride * height;
    int fd = memfd_create("picture", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size))
        fail("memfd");
    unsigned *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        fail("mmap");
    for (int i = 0; i < width * height; i++)
        pixels[i] = 0xff204060;
    munmap(pixels, size);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width, height, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, width, height);
    wl_surface_commit(surface);
    if (!drawn++)
        say("ready", "%dx%d", width, height);
}

static void on_ping(void *data, struct xdg_wm_base *base, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(base, serial);
}
static const struct xdg_wm_base_listener shell_events = {on_ping};

static void on_surface(void *data, struct xdg_surface *it, uint32_t serial)
{
    (void)data;
    xdg_surface_ack_configure(it, serial);
    draw();
}
static const struct xdg_surface_listener surface_events = {on_surface};

static void on_size(void *data, struct xdg_toplevel *top, int32_t w, int32_t h, struct wl_array *states)
{
    (void)data, (void)top, (void)states;
    if (w > 0 && h > 0)
        width = w, height = h;
}
static void on_close(void *data, struct xdg_toplevel *top)
{
    (void)data, (void)top;
    close_asked();
}
static void on_bounds(void *data, struct xdg_toplevel *top, int32_t w, int32_t h)
{
    (void)data, (void)top, (void)w, (void)h;
}
static void on_abilities(void *data, struct xdg_toplevel *top, struct wl_array *abilities)
{
    (void)data, (void)top, (void)abilities;
}
static const struct xdg_toplevel_listener top_events = {on_size, on_close, on_bounds, on_abilities};

static void on_keymap(void *data, struct wl_keyboard *it, uint32_t format, int32_t fd, uint32_t size)
{
    (void)data, (void)it, (void)format, (void)size;
    close(fd);
}
static void on_enter(void *data, struct wl_keyboard *it, uint32_t serial, struct wl_surface *of, struct wl_array *keys)
{
    (void)data, (void)it, (void)serial, (void)of, (void)keys;
    say("focus", "in");
}
static void on_leave(void *data, struct wl_keyboard *it, uint32_t serial, struct wl_surface *of)
{
    (void)data, (void)it, (void)serial, (void)of;
    say("focus", "out");
}
static void on_key(void *data, struct wl_keyboard *it, uint32_t serial, uint32_t at, uint32_t key, uint32_t down)
{
    (void)data, (void)it, (void)serial, (void)at;
    say("key", "%u %s", key, down ? "down" : "up");
}
static void on_modifiers(void *data, struct wl_keyboard *it, uint32_t serial, uint32_t a, uint32_t b, uint32_t c, uint32_t d)
{
    (void)data, (void)it, (void)serial, (void)a, (void)b, (void)c, (void)d;
}
static void on_repeat(void *data, struct wl_keyboard *it, int32_t rate, int32_t delay)
{
    (void)data, (void)it, (void)rate, (void)delay;
}
static const struct wl_keyboard_listener keyboard_events = {on_keymap, on_enter, on_leave, on_key, on_modifiers, on_repeat};

static void on_global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version)
{
    (void)data, (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    else if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, "wl_seat"))
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 4);
    else if (!strcmp(interface, "xdg_wm_base"))
        shell = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(interface, "wp_security_context_manager_v1"))
        contexts = wl_registry_bind(registry, name, &wp_security_context_manager_v1_interface, 1);
}
static void on_global_gone(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data, (void)registry, (void)name;
}
static const struct wl_registry_listener registry_events = {on_global, on_global_gone};

static struct wl_display *join(void)
{
    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        fail("no Wayland display");
    wl_registry_add_listener(wl_display_get_registry(display), &registry_events, NULL);
    wl_display_roundtrip(display);
    return display;
}

static void run_wayland(const char *title)
{
    struct wl_display *display = join();
    if (!compositor || !shm || !seat || !shell)
        fail("the compositor lacks something");
    say("sandboxed", "%s", contexts ? "no" : "yes");
    xdg_wm_base_add_listener(shell, &shell_events, NULL);
    wl_keyboard_add_listener(wl_seat_get_keyboard(seat), &keyboard_events, NULL);
    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *role = xdg_wm_base_get_xdg_surface(shell, surface);
    xdg_surface_add_listener(role, &surface_events, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(role);
    xdg_toplevel_add_listener(top, &top_events, NULL);
    xdg_toplevel_set_title(top, title);
    if (full)
        xdg_toplevel_set_fullscreen(top, NULL);
    wl_surface_commit(surface);
    for (;;) {
        while (wl_display_prepare_read(display))
            wl_display_dispatch_pending(display);
        wl_display_flush(display);
        wait_for(wl_display_get_fd(display));
        struct pollfd has = {.fd = wl_display_get_fd(display), .events = POLLIN};
        if (poll(&has, 1, 0) > 0)
            wl_display_read_events(display);
        else
            wl_display_cancel_read(display);
        if (wl_display_dispatch_pending(display) < 0)
            fail("the connection has ended");
    }
}

static int run_context(const char *path, char **command)
{
    struct wl_display *display = join();
    if (!contexts)
        fail("the compositor has no security contexts");
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    int ends[2], listener = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0), status = 0;
    snprintf(address.sun_path, sizeof address.sun_path, "%s", path);
    unlink(path);
    if (listener < 0 || bind(listener, (struct sockaddr *)&address, sizeof address) || listen(listener, 8) ||
        pipe2(ends, O_CLOEXEC))
        fail(path);
    struct wp_security_context_v1 *context = wp_security_context_manager_v1_create_listener(contexts, listener, ends[0]);
    wp_security_context_v1_set_sandbox_engine(context, "io.github.ferestre.test");
    wp_security_context_v1_set_app_id(context, "test.sandbox");
    wp_security_context_v1_set_instance_id(context, "1");
    wp_security_context_v1_commit(context);
    if (wl_display_roundtrip(display) < 0)
        fail("the context was refused");
    pid_t child = fork();
    if (!child) {
        execvp(command[0], command);
        fail(command[0]);
    }
    waitpid(child, &status, 0);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}

static void run_x11(const char *title)
{
    Display *display = XOpenDisplay(NULL);
    if (!display)
        fail("no X11 display");
    int screen = DefaultScreen(display);
    if (full)
        width = DisplayWidth(display, screen), height = DisplayHeight(display, screen);
    Window window = XCreateSimpleWindow(display, RootWindow(display, screen), 0, 0, width, height, 0, 0, 0x204060);
    Atom gone = XInternAtom(display, "WM_DELETE_WINDOW", False);
    XStoreName(display, window, title);
    XSetWMProtocols(display, window, &gone, 1);
    /* As toolkits do. In a sandbox it is another process's number outside. */
    long pid = getpid();
    XChangeProperty(display, window, XInternAtom(display, "_NET_WM_PID", False), XA_CARDINAL, 32, PropModeReplace,
                    (unsigned char *)&pid, 1);
    if (full) {
        Atom state = XInternAtom(display, "_NET_WM_STATE_FULLSCREEN", False);
        XChangeProperty(display, window, XInternAtom(display, "_NET_WM_STATE", False), XA_ATOM, 32, PropModeReplace,
                        (unsigned char *)&state, 1);
    }
    XSelectInput(display, window, KeyPressMask | KeyReleaseMask | FocusChangeMask | ExposureMask);
    XMapWindow(display, window);
    for (;;) {
        while (XPending(display)) {
            XEvent event;
            XNextEvent(display, &event);
            if (event.type == Expose && !drawn++)
                say("ready", "%dx%d", width, height);
            else if (event.type == KeyPress || event.type == KeyRelease)
                say("key", "%u %s", event.xkey.keycode - 8, event.type == KeyPress ? "down" : "up");
            else if (event.type == FocusIn || event.type == FocusOut)
                say("focus", event.type == FocusIn ? "in" : "out");
            else if (event.type == ClientMessage && (Atom)event.xclient.data.l[0] == gone)
                close_asked();
        }
        wait_for(ConnectionNumber(display));
    }
}

int main(int argc, char **argv)
{
    if (argc > 3 && !strcmp(argv[1], "context"))
        return run_context(argv[2], argv + 3);
    if (argc < 5)
        return 2;
    if (!(out = fopen(argv[2], "ae")) || asprintf((char **)&stays, "%s.stays", argv[2]) < 0)
        fail(argv[2]);
    width = 1280, height = 720;
    full = !strcmp(argv[3], "full");
    if (!full && sscanf(argv[3], "%dx%d", &width, &height) != 2)
        return 2;
    if (argc > 6 && !strcmp(argv[5], "--"))
        program = argv + 6;
    signal(SIGUSR1, on_signal);
    if (!strcmp(argv[1], "x11"))
        run_x11(argv[4]);
    run_wayland(argv[4]);
    return 0;
}
