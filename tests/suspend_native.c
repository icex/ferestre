/* A game that is a Linux program, for tests/suspend_native.py: a window of
 * Wayland's without a toolkit, which draws all the time, plays a tone through
 * PipeWire and looks at the clock.
 *
 *     native-game FOLDER TITLE [PROGRAM ...]
 *
 * In FOLDER it writes, each file in one piece:
 *
 *     pid       its number, as it knows it itself
 *     beat      how often it has gone round, which is 50 times a second
 *     drawn     how many pictures the desktop has asked for
 *     played    how many samples PipeWire has taken
 *     jumps     each time that more than half a second was gone at once, in ms
 *     verified  once there is a file `verify`: whether its memory is as it was
 *     saved     when it was asked to close, after which it ends
 *
 * On SIGUSR1 it starts PROGRAM. With a file `deaf` it does not close. FULLSCREEN
 * in the environment has it fill the screen, on black. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <pipewire/pipewire.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <spa/param/audio/format-utils.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include "xdg-shell-client-protocol.h"

enum { WIDTH = 640, HEIGHT = 360, STRIDE = WIDTH * 4, SIZE = STRIDE * HEIGHT, RATE = 48000 };

static const char *folder;
static char **program;
static volatile sig_atomic_t starts, ends;
static uint64_t beats, drawn, *memory;
static size_t words;
static atomic_ullong played;

static void fail(const char *what)
{
    fprintf(stderr, "native-game: %s: %s\n", what, strerror(errno));
    exit(1);
}

static int64_t now(void)
{
    struct timespec it;
    clock_gettime(CLOCK_MONOTONIC, &it);
    return it.tv_sec * 1000LL + it.tv_nsec / 1000000;
}

static const char *path(const char *name)
{
    static char all[2][4096];
    static int which;
    which = !which;
    snprintf(all[which], sizeof all[which], "%s/%s", folder, name);
    return all[which];
}

/* It is read at any moment. */
static void say(const char *name, const char *text)
{
    char new[64];
    snprintf(new, sizeof new, "%s.new", name);
    FILE *file = fopen(path(new), "we");
    if (!file || fputs(text, file) < 0 || fclose(file) || rename(path(new), path(name)))
        fail(name);
}

static void count(const char *name, uint64_t number)
{
    char text[32];
    snprintf(text, sizeof text, "%llu", (unsigned long long)number);
    say(name, text);
}

/* Memory that is no page like another, and what it adds up to. */
static uint64_t sum(int fills)
{
    uint64_t state = 88172645463325252ULL, all = 0;
    for (size_t i = 0; i < words; i++) {
        state ^= state << 13, state ^= state >> 7, state ^= state << 17;
        if (fills)
            memory[i] = state;
        all = all * 31 + memory[i];
    }
    return all;
}

/* Sound. */

static struct pw_stream *stream;

static void on_process(void *data)
{
    static double at;
    struct pw_buffer *buffer = pw_stream_dequeue_buffer(stream);
    (void)data;
    if (!buffer)
        return;
    struct spa_data *to = &buffer->buffer->datas[0];
    int16_t *samples = to->data;
    uint32_t most = to->maxsize / sizeof *samples;
    if (buffer->requested && buffer->requested < most)
        most = buffer->requested;
    for (uint32_t i = 0; samples && i < most; i++, at += 2 * M_PI * 440 / RATE)
        samples[i] = 8000 * sin(at);
    to->chunk->offset = 0;
    to->chunk->stride = sizeof *samples;
    to->chunk->size = samples ? most * sizeof *samples : 0;
    pw_stream_queue_buffer(stream, buffer);
    atomic_fetch_add(&played, most);
}
static const struct pw_stream_events stream_events = {PW_VERSION_STREAM_EVENTS, .process = on_process};

static void play(void)
{
    uint8_t space[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(space, sizeof space);
    const struct spa_pod *format = spa_format_audio_raw_build(
        &builder, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_S16, .channels = 1, .rate = RATE));
    pw_init(NULL, NULL);
    struct pw_thread_loop *loop = pw_thread_loop_new("sound", NULL);
    stream = pw_stream_new_simple(pw_thread_loop_get_loop(loop), "native-game",
                                  pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
                                                    PW_KEY_MEDIA_ROLE, "Game", NULL),
                                  &stream_events, NULL);
    if (!stream || pw_stream_connect(stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
                                     PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
                                     &format, 1) < 0)
        fail("no sound");
    pw_thread_loop_start(loop);
}

/* The window. */

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *shell;
static struct wl_surface *surface;
static struct wl_buffer *buffers[2];
static uint32_t *pixels;

static void draw(void);

static void on_frame(void *data, struct wl_callback *callback, uint32_t time)
{
    (void)data, (void)time;
    wl_callback_destroy(callback);
    draw();
}
static const struct wl_callback_listener frame_events = {on_frame};

static void draw(void)
{
    int which = drawn++ % 2, left = beats * 4 % WIDTH;
    uint32_t *to = pixels + which * WIDTH * HEIGHT;
    for (int i = 0; i < WIDTH * HEIGHT; i++)
        to[i] = abs(i % WIDTH - left) < 20 ? 0xfff4f4f4 : 0xff204060;
    wl_callback_add_listener(wl_surface_frame(surface), &frame_events, NULL);
    wl_surface_attach(surface, buffers[which], 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(surface);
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
    if (!drawn)
        draw();
    else
        wl_surface_commit(surface);
}
static const struct xdg_surface_listener surface_events = {on_surface};

static void on_size(void *data, struct xdg_toplevel *top, int32_t w, int32_t h, struct wl_array *states)
{
    (void)data, (void)top, (void)w, (void)h, (void)states;
}
static void on_close(void *data, struct xdg_toplevel *top)
{
    (void)data, (void)top;
    ends = 1;
}
static const struct xdg_toplevel_listener top_events = {.configure = on_size, .close = on_close};

static void on_global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version)
{
    (void)data, (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    else if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, "xdg_wm_base"))
        shell = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
}
static void on_global_gone(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data, (void)registry, (void)name;
}
static const struct wl_registry_listener registry_events = {on_global, on_global_gone};

static struct wl_display *open_window(const char *title)
{
    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        fail("no Wayland display");
    wl_registry_add_listener(wl_display_get_registry(display), &registry_events, NULL);
    wl_display_roundtrip(display);
    int fd = memfd_create("pictures", MFD_CLOEXEC);
    if (!compositor || !shm || !shell || fd < 0 || ftruncate(fd, 2 * SIZE))
        fail("no window");
    pixels = mmap(NULL, 2 * SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        fail("mmap");
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, 2 * SIZE);
    for (int i = 0; i < 2; i++)
        buffers[i] = wl_shm_pool_create_buffer(pool, i * SIZE, WIDTH, HEIGHT, STRIDE, WL_SHM_FORMAT_XRGB8888);
    xdg_wm_base_add_listener(shell, &shell_events, NULL);
    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *role = xdg_wm_base_get_xdg_surface(shell, surface);
    xdg_surface_add_listener(role, &surface_events, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(role);
    xdg_toplevel_add_listener(top, &top_events, NULL);
    xdg_toplevel_set_title(top, title);
    if (getenv("FULLSCREEN"))
        xdg_toplevel_set_fullscreen(top, NULL);
    wl_surface_commit(surface);
    return display;
}

static void on_signal(int number)
{
    if (number == SIGUSR1)
        starts = 1;
    else
        ends = 1;
}

int main(int argc, char **argv)
{
    if (argc < 3)
        return 2;
    folder = argv[1];
    program = argv + 3;
    signal(SIGTERM, on_signal);
    signal(SIGUSR1, on_signal);
    signal(SIGCHLD, SIG_IGN);
    const char *megabytes = getenv("MEGABYTES");
    words = (megabytes ? strtoul(megabytes, NULL, 10) : 1) << 17;
    memory = malloc(words * sizeof *memory);
    if (!memory)
        fail("memory");
    uint64_t good = sum(1);
    struct wl_display *display = open_window(argv[2]);
    if (!getenv("SILENT"))
        play();
    count("pid", getpid());
    FILE *jumps = fopen(path("jumps"), "we");
    if (!jumps)
        fail("jumps");
    for (int64_t last = now(), next = last;;) {
        while (wl_display_prepare_read(display))
            wl_display_dispatch_pending(display);
        wl_display_flush(display);
        struct pollfd has = {.fd = wl_display_get_fd(display), .events = POLLIN};
        int left = next - now();
        if (poll(&has, 1, left > 0 ? left : 0) > 0)
            wl_display_read_events(display);
        else
            wl_display_cancel_read(display);
        if (wl_display_dispatch_pending(display) < 0)
            fail("the desktop has ended the connection");
        int64_t at = now();
        if (at - last > 500) {
            fprintf(jumps, "%lld\n", (long long)(at - last));
            fflush(jumps);
        }
        last = at;
        if (starts && *program) {
            starts = 0;
            if (!fork()) {
                execvp(*program, program);
                fail(*program);
            }
        }
        if (ends && access(path("deaf"), F_OK)) {
            count("saved", beats);
            return 0;
        }
        if (at < next)
            continue;
        next = at + 20;
        count("beat", ++beats);
        count("drawn", drawn);
        count("played", atomic_load(&played));
        if (!access(path("verify"), F_OK)) {
            unlink(path("verify"));
            say("verified", sum(0) == good ? "good" : "bad");
        }
    }
}
