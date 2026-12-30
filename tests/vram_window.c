// vram_window BUFFERS KILOBYTES: a Wayland window that draws all the time, and has so many buffers of that size
// mapped, for tests/suspend_graphics.py. Prints a line for each picture.
#include <epoxy/gl.h>
#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>

static int buffers, kilobytes, pictures;

static void fill(GtkGLArea *area) {
    const GLbitfield stays = GL_MAP_WRITE_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT;
    gtk_gl_area_make_current(area);
    for (int i = 0; i < buffers; i++) {
        GLuint buffer;
        glGenBuffers(1, &buffer);
        glBindBuffer(GL_ARRAY_BUFFER, buffer);
        glBufferStorage(GL_ARRAY_BUFFER, (GLsizeiptr)kilobytes << 10, 0, stays);
        char *at = glMapBufferRange(GL_ARRAY_BUFFER, 0, (GLsizeiptr)kilobytes << 10, stays);
        if (!at) { fprintf(stderr, "buffer %d cannot be mapped\n", i); exit(1); }
        *at = i;
    }
}
static gboolean draw(GtkGLArea *area, GdkGLContext *context, gpointer data) {
    glClearColor((pictures % 100) / 100.0f, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    printf("%d %d\n", pictures++, glGetError());
    fflush(stdout);
    return TRUE;
}
static gboolean again(GtkWidget *area, GdkFrameClock *clock, gpointer data) { gtk_widget_queue_draw(area); return TRUE; }

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    buffers = atoi(argv[1]), kilobytes = atoi(argv[2]);
    gtk_init();
    GtkWidget *window = gtk_window_new(), *area = gtk_gl_area_new();
    gtk_window_set_title(GTK_WINDOW(window), "Many buffers");
    gtk_window_set_default_size(GTK_WINDOW(window), 900, 600);
    gtk_gl_area_set_required_version(GTK_GL_AREA(area), 4, 5);
    g_signal_connect(area, "realize", G_CALLBACK(fill), 0);
    g_signal_connect(area, "render", G_CALLBACK(draw), 0);
    gtk_widget_add_tick_callback(area, again, 0, 0);
    gtk_window_set_child(GTK_WINDOW(window), area);
    gtk_window_present(GTK_WINDOW(window));
    for (;;) g_main_context_iteration(0, TRUE);
}
