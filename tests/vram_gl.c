// vram_gl FRAMES [MB]: draws with OpenGL without a window and prints a hash of every picture, for
// tests/suspend_vram.py. Each picture is made from the one before it, a texture, and vertices written
// by the CPU to memory that stays mapped, so two runs print the same, unless something was lost.
// With MB there are so many more textures, of which each picture uses the next.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include <GL/glext.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define MOST 1000
#define W 1280
#define H 720
#define CORNERS 3000
#define FAIL(what) do { fprintf(stderr, "%s failed\n", what); return 1; } while (0)

static const char *vertex = "#version 450\n"
    "layout(location = 0) in vec4 at; out vec2 uv;\n"
    "void main() { gl_Position = vec4(at.xy, 0, 1); uv = at.zw; }";
static const char *fragment = "#version 450\n"
    "layout(binding = 0) uniform sampler2D last; layout(binding = 1) uniform sampler2D paper;\n"
    "in vec2 uv; out vec4 colour;\n"
    "void main() { colour = fract(texture(paper, uv) * 0.7 + texelFetch(last, ivec2(gl_FragCoord.yx) % ivec2(1280, 720), 0) * 0.6); }";

static uint32_t random_number(void) { static uint32_t x = 1; x ^= x << 13; x ^= x >> 17; return x ^= x << 5; }

static GLuint shader(GLenum type, const char *text) {
    GLuint s = glCreateShader(type); GLint ok;
    glShaderSource(s, 1, &text, 0); glCompileShader(s); glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    return ok ? s : 0;
}

int main(int argc, char **argv) {
    int frames = argc > 1 ? atoi(argv[1]) : 1000, more = argc > 2 ? atoi(argv[2]) * 1000 / (W * H * 4 / 1000) : 0;
    if (more > MOST) return 2;
    PFNEGLGETPLATFORMDISPLAYEXTPROC get = (void *)eglGetProcAddress("eglGetPlatformDisplayEXT");
    EGLDisplay display = get ? get(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, 0) : 0;
    if (!eglInitialize(display, 0, 0) || !eglBindAPI(EGL_OPENGL_API)) FAIL("EGL");
    const EGLint want[] = {EGL_CONTEXT_MAJOR_VERSION, 4, EGL_CONTEXT_MINOR_VERSION, 5, EGL_NONE};
    EGLContext context = eglCreateContext(display, EGL_NO_CONFIG_KHR, 0, want);
    if (!eglMakeCurrent(display, 0, 0, context)) FAIL("the context");
    fprintf(stderr, "%s\n", glGetString(GL_RENDERER));

    GLuint program = glCreateProgram(), textures[3 + MOST], targets[2], array, vertices, reader;
    glAttachShader(program, shader(GL_VERTEX_SHADER, vertex));
    glAttachShader(program, shader(GL_FRAGMENT_SHADER, fragment));
    glLinkProgram(program); glUseProgram(program);
    uint32_t *pixels = malloc(W * H * 4);
    glCreateTextures(GL_TEXTURE_2D, 3 + more, textures); glCreateFramebuffers(2, targets);
    for (int i = 0; i < 3 + more; i++) {
        for (int k = 0; k < W * H; k++) pixels[k] = random_number();
        glTextureStorage2D(textures[i], 1, GL_RGBA8, W, H);
        glTextureSubImage2D(textures[i], 0, 0, 0, W, H, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        if (i < 2) glNamedFramebufferTexture(targets[i], GL_COLOR_ATTACHMENT0, textures[i], 0);
    }
    const GLbitfield stays = GL_MAP_WRITE_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT;
    glCreateBuffers(1, &vertices); glNamedBufferStorage(vertices, CORNERS * 16, 0, stays);
    float *corner = glMapNamedBufferRange(vertices, 0, CORNERS * 16, stays);
    glCreateBuffers(1, &reader); glNamedBufferStorage(reader, W * H * 4, 0, GL_MAP_READ_BIT);
    glCreateVertexArrays(1, &array); glBindVertexArray(array);
    glVertexArrayVertexBuffer(array, 0, vertices, 0, 16); glEnableVertexArrayAttrib(array, 0);
    glVertexArrayAttribFormat(array, 0, 4, GL_FLOAT, GL_FALSE, 0);
    glViewport(0, 0, W, H);

    for (int f = 0; f < frames; f++) {
        for (int i = 0; i < CORNERS * 4; i++) corner[i] = (random_number() >> 8) / 8388608.0f - 1;
        glBindFramebuffer(GL_FRAMEBUFFER, targets[f & 1]); glBindTextureUnit(0, textures[~f & 1]);
        glBindTextureUnit(1, textures[2 + f % (1 + more)]);
        glDrawArrays(GL_TRIANGLES, 0, CORNERS);
        glBindBuffer(GL_PIXEL_PACK_BUFFER, reader);
        glReadPixels(0, 0, W, H, GL_RGBA, GL_UNSIGNED_BYTE, 0);
        const uint32_t *p = glMapNamedBuffer(reader, GL_READ_ONLY);
        if (!p) FAIL("reading");
        uint64_t hash = 14695981039346656037ull;
        for (int i = 0; i < W * H; i++) hash = (hash ^ p[i]) * 1099511628211ull;
        glUnmapNamedBuffer(reader);
        printf("%d %016lx\n", f, hash);
        if (f == 10) { puts("ready"); fflush(stdout); }
    }
    if (glGetError()) FAIL("OpenGL");
    puts("ok");
    return 0;
}
