/*
 * FluxUI EGL/GLES2/GLES3 Bezel Overlay Hook (LD_PRELOAD) for Pocket AIS (RK3562).
 *
 * Intercepts eglSwapBuffers / eglSwapBuffersWithDamage{KHR,EXT} inside the
 * Weston Wayland sandbox (PPSSPP, Flycast, DraStic, GLES PortMaster) and draws
 * a full-screen RGBA8888 bezel image on top of the emulator framebuffer before
 * presenting, with full GLES 2/3 state preservation and zero external headers.
 *
 * Activation:
 *   FLUX_BEZEL_RAW=/tmp/flux-bezel.rgba       (16-byte "FXBZ" header + W*H*4 RGBA)
 *   FLUX_BEZEL_HIDE_FLAG=/tmp/flux-bezel.hide (optional: skip draw while present)
 */

#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* ---- Minimal EGL / GLES2 / GLES3 ABI definitions (headerless) ---- */
typedef void *EGLDisplay;
typedef void *EGLSurface;
typedef void *EGLContext;
typedef unsigned int EGLBoolean;
typedef int32_t EGLint;
typedef void (*EGLFuncPtr)(void);

typedef unsigned int GLenum;
typedef unsigned char GLboolean;
typedef unsigned int GLbitfield;
typedef int GLint;
typedef unsigned int GLuint;
typedef int GLsizei;
typedef float GLfloat;
typedef intptr_t GLsizeiptr;
typedef char GLchar;

#define EGL_FALSE 0
#define EGL_NO_CONTEXT ((EGLContext)0)
#define EGL_HEIGHT 0x3056
#define EGL_WIDTH 0x3057

#define GL_FALSE 0
#define GL_TRUE 1
#define GL_TRIANGLE_STRIP 0x0005
#define GL_UNSIGNED_BYTE 0x1401
#define GL_FLOAT 0x1406
#define GL_RGBA 0x1908
#define GL_TEXTURE_2D 0x0DE1
#define GL_TEXTURE0 0x84C0
#define GL_TEXTURE_MAG_FILTER 0x2800
#define GL_TEXTURE_MIN_FILTER 0x2801
#define GL_TEXTURE_WRAP_S 0x2802
#define GL_TEXTURE_WRAP_T 0x2803
#define GL_LINEAR 0x2601
#define GL_CLAMP_TO_EDGE 0x812F
#define GL_ARRAY_BUFFER 0x8892
#define GL_STATIC_DRAW 0x88E4
#define GL_PIXEL_UNPACK_BUFFER 0x88EC
#define GL_PIXEL_UNPACK_BUFFER_BINDING 0x88EF
#define GL_VERTEX_SHADER 0x8B31
#define GL_FRAGMENT_SHADER 0x8B30
#define GL_COMPILE_STATUS 0x8B81
#define GL_LINK_STATUS 0x8B82
#define GL_FRAMEBUFFER 0x8D40
#define GL_FRAMEBUFFER_BINDING 0x8CA6
#define GL_CURRENT_PROGRAM 0x8B8D
#define GL_VIEWPORT 0x0BA2
#define GL_ACTIVE_TEXTURE 0x84E0
#define GL_TEXTURE_BINDING_2D 0x8069
#define GL_ARRAY_BUFFER_BINDING 0x8894
#define GL_VERTEX_ARRAY_BINDING 0x85B5
#define GL_SAMPLER_BINDING 0x8919
#define GL_BLEND 0x0BE2
#define GL_SRC_ALPHA 0x0302
#define GL_ONE_MINUS_SRC_ALPHA 0x0303
#define GL_FUNC_ADD 0x8006
#define GL_BLEND_DST_RGB 0x80C8
#define GL_BLEND_SRC_RGB 0x80C9
#define GL_BLEND_DST_ALPHA 0x80CA
#define GL_BLEND_SRC_ALPHA 0x80CB
#define GL_BLEND_EQUATION_RGB 0x8009
#define GL_BLEND_EQUATION_ALPHA 0x883D
#define GL_SCISSOR_TEST 0x0C11
#define GL_DEPTH_TEST 0x0B71
#define GL_STENCIL_TEST 0x0B90
#define GL_CULL_FACE 0x0B44
#define GL_DITHER 0x0BD0
#define GL_COLOR_WRITEMASK 0x0C23
#define GL_UNPACK_ALIGNMENT 0x0CF5
#define GL_UNPACK_ROW_LENGTH 0x0CF2
#define GL_UNPACK_SKIP_ROWS 0x0CF3
#define GL_UNPACK_SKIP_PIXELS 0x0CF4
#define GL_VERTEX_ATTRIB_ARRAY_ENABLED 0x8622
#define GL_VERTEX_ATTRIB_ARRAY_SIZE 0x8623
#define GL_VERTEX_ATTRIB_ARRAY_STRIDE 0x8624
#define GL_VERTEX_ATTRIB_ARRAY_TYPE 0x8625
#define GL_VERTEX_ATTRIB_ARRAY_NORMALIZED 0x886A
#define GL_VERTEX_ATTRIB_ARRAY_BUFFER_BINDING 0x889F
#define GL_VERTEX_ATTRIB_ARRAY_POINTER 0x8645

/* ---- Function pointer typedefs ---- */
typedef EGLBoolean (*PFN_eglSwapBuffers)(EGLDisplay, EGLSurface);
typedef EGLBoolean (*PFN_eglSwapBuffersWithDamage)(EGLDisplay, EGLSurface, const EGLint *, EGLint);
typedef EGLContext (*PFN_eglGetCurrentContext)(void);
typedef EGLBoolean (*PFN_eglQuerySurface)(EGLDisplay, EGLSurface, EGLint, EGLint *);
typedef EGLFuncPtr (*PFN_eglGetProcAddress)(const char *);

typedef GLenum (*PFN_glGetError)(void);
typedef void (*PFN_glGetIntegerv)(GLenum, GLint *);
typedef void (*PFN_glGetBooleanv)(GLenum, GLboolean *);
typedef GLboolean (*PFN_glIsEnabled)(GLenum);
typedef void (*PFN_glEnable)(GLenum);
typedef void (*PFN_glDisable)(GLenum);
typedef void (*PFN_glViewport)(GLint, GLint, GLsizei, GLsizei);
typedef void (*PFN_glColorMask)(GLboolean, GLboolean, GLboolean, GLboolean);
typedef void (*PFN_glBlendFuncSeparate)(GLenum, GLenum, GLenum, GLenum);
typedef void (*PFN_glBlendEquationSeparate)(GLenum, GLenum);
typedef void (*PFN_glActiveTexture)(GLenum);
typedef void (*PFN_glBindTexture)(GLenum, GLuint);
typedef void (*PFN_glGenTextures)(GLsizei, GLuint *);
typedef void (*PFN_glTexParameteri)(GLenum, GLenum, GLint);
typedef void (*PFN_glPixelStorei)(GLenum, GLint);
typedef void (*PFN_glTexImage2D)(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, const void *);
typedef void (*PFN_glBindFramebuffer)(GLenum, GLuint);
typedef void (*PFN_glUseProgram)(GLuint);
typedef GLuint (*PFN_glCreateShader)(GLenum);
typedef void (*PFN_glShaderSource)(GLuint, GLsizei, const GLchar *const *, const GLint *);
typedef void (*PFN_glCompileShader)(GLuint);
typedef void (*PFN_glGetShaderiv)(GLuint, GLenum, GLint *);
typedef void (*PFN_glDeleteShader)(GLuint);
typedef GLuint (*PFN_glCreateProgram)(void);
typedef void (*PFN_glAttachShader)(GLuint, GLuint);
typedef void (*PFN_glBindAttribLocation)(GLuint, GLuint, const GLchar *);
typedef void (*PFN_glLinkProgram)(GLuint);
typedef void (*PFN_glGetProgramiv)(GLuint, GLenum, GLint *);
typedef void (*PFN_glDeleteProgram)(GLuint);
typedef GLint (*PFN_glGetUniformLocation)(GLuint, const GLchar *);
typedef void (*PFN_glUniform1i)(GLint, GLint);
typedef void (*PFN_glGenBuffers)(GLsizei, GLuint *);
typedef void (*PFN_glBindBuffer)(GLenum, GLuint);
typedef void (*PFN_glBufferData)(GLenum, GLsizeiptr, const void *, GLenum);
typedef void (*PFN_glEnableVertexAttribArray)(GLuint);
typedef void (*PFN_glDisableVertexAttribArray)(GLuint);
typedef void (*PFN_glVertexAttribPointer)(GLuint, GLint, GLenum, GLboolean, GLsizei, const void *);
typedef void (*PFN_glGetVertexAttribiv)(GLuint, GLenum, GLint *);
typedef void (*PFN_glGetVertexAttribPointerv)(GLuint, GLenum, void **);
typedef void (*PFN_glDrawArrays)(GLenum, GLint, GLsizei);
typedef void (*PFN_glGenVertexArrays)(GLsizei, GLuint *);
typedef void (*PFN_glBindVertexArray)(GLuint);
typedef void (*PFN_glBindSampler)(GLuint, GLuint);

static struct {
    int egl_resolved;
    int gl_resolved;
    int gl_ok;
    PFN_eglSwapBuffers eglSwapBuffers;
    PFN_eglSwapBuffersWithDamage eglSwapBuffersWithDamageKHR;
    PFN_eglSwapBuffersWithDamage eglSwapBuffersWithDamageEXT;
    PFN_eglGetCurrentContext eglGetCurrentContext;
    PFN_eglQuerySurface eglQuerySurface;
    PFN_eglGetProcAddress eglGetProcAddress;

    PFN_glGetError glGetError;
    PFN_glGetIntegerv glGetIntegerv;
    PFN_glGetBooleanv glGetBooleanv;
    PFN_glIsEnabled glIsEnabled;
    PFN_glEnable glEnable;
    PFN_glDisable glDisable;
    PFN_glViewport glViewport;
    PFN_glColorMask glColorMask;
    PFN_glBlendFuncSeparate glBlendFuncSeparate;
    PFN_glBlendEquationSeparate glBlendEquationSeparate;
    PFN_glActiveTexture glActiveTexture;
    PFN_glBindTexture glBindTexture;
    PFN_glGenTextures glGenTextures;
    PFN_glTexParameteri glTexParameteri;
    PFN_glPixelStorei glPixelStorei;
    PFN_glTexImage2D glTexImage2D;
    PFN_glBindFramebuffer glBindFramebuffer;
    PFN_glUseProgram glUseProgram;
    PFN_glCreateShader glCreateShader;
    PFN_glShaderSource glShaderSource;
    PFN_glCompileShader glCompileShader;
    PFN_glGetShaderiv glGetShaderiv;
    PFN_glDeleteShader glDeleteShader;
    PFN_glCreateProgram glCreateProgram;
    PFN_glAttachShader glAttachShader;
    PFN_glBindAttribLocation glBindAttribLocation;
    PFN_glLinkProgram glLinkProgram;
    PFN_glGetProgramiv glGetProgramiv;
    PFN_glDeleteProgram glDeleteProgram;
    PFN_glGetUniformLocation glGetUniformLocation;
    PFN_glUniform1i glUniform1i;
    PFN_glGenBuffers glGenBuffers;
    PFN_glBindBuffer glBindBuffer;
    PFN_glBufferData glBufferData;
    PFN_glEnableVertexAttribArray glEnableVertexAttribArray;
    PFN_glDisableVertexAttribArray glDisableVertexAttribArray;
    PFN_glVertexAttribPointer glVertexAttribPointer;
    PFN_glGetVertexAttribiv glGetVertexAttribiv;
    PFN_glGetVertexAttribPointerv glGetVertexAttribPointerv;
    PFN_glDrawArrays glDrawArrays;
    /* Optional GLES 3.0 entry points */
    PFN_glGenVertexArrays glGenVertexArrays;
    PFN_glBindVertexArray glBindVertexArray;
    PFN_glBindSampler glBindSampler;
} g_fn;

typedef struct {
    EGLContext ctx;
    GLuint program;
    GLuint vbo;
    GLuint vao;
    GLuint tex;
    GLint loc_tex;
    int initialized;
    int failed;
} BezelGlState;

static BezelGlState g_gl;
static uint8_t *g_rgba_pixels = NULL;
static uint32_t g_rgba_w = 0;
static uint32_t g_rgba_h = 0;
static int g_bezel_load_tried = 0;
static __thread int g_in_swap = 0;

static void *resolve_egl_sym(const char *name) {
    void *sym = dlsym(RTLD_NEXT, name);
    if (!sym) {
        void *h = dlopen("libEGL.so.1", RTLD_LAZY | RTLD_NOLOAD);
        if (h) {
            sym = dlsym(h, name);
        }
    }
    return sym;
}

static void resolve_egl_funcs(void) {
    if (g_fn.egl_resolved) {
        return;
    }
    g_fn.egl_resolved = 1;
    g_fn.eglSwapBuffers = (PFN_eglSwapBuffers)resolve_egl_sym("eglSwapBuffers");
    g_fn.eglGetCurrentContext = (PFN_eglGetCurrentContext)resolve_egl_sym("eglGetCurrentContext");
    g_fn.eglQuerySurface = (PFN_eglQuerySurface)resolve_egl_sym("eglQuerySurface");
    g_fn.eglGetProcAddress = (PFN_eglGetProcAddress)resolve_egl_sym("eglGetProcAddress");
    g_fn.eglSwapBuffersWithDamageKHR =
        (PFN_eglSwapBuffersWithDamage)resolve_egl_sym("eglSwapBuffersWithDamageKHR");
    g_fn.eglSwapBuffersWithDamageEXT =
        (PFN_eglSwapBuffersWithDamage)resolve_egl_sym("eglSwapBuffersWithDamageEXT");
    if (g_fn.eglGetProcAddress) {
        if (!g_fn.eglSwapBuffersWithDamageKHR) {
            g_fn.eglSwapBuffersWithDamageKHR =
                (PFN_eglSwapBuffersWithDamage)g_fn.eglGetProcAddress("eglSwapBuffersWithDamageKHR");
        }
        if (!g_fn.eglSwapBuffersWithDamageEXT) {
            g_fn.eglSwapBuffersWithDamageEXT =
                (PFN_eglSwapBuffersWithDamage)g_fn.eglGetProcAddress("eglSwapBuffersWithDamageEXT");
        }
    }
}

static void *resolve_gl_sym(const char *name) {
    void *sym = NULL;
    if (g_fn.eglGetProcAddress) {
        sym = (void *)g_fn.eglGetProcAddress(name);
    }
    if (!sym) {
        sym = dlsym(RTLD_DEFAULT, name);
    }
    if (!sym) {
        void *h = dlopen("libGLESv2.so.2", RTLD_LAZY | RTLD_NOLOAD);
        if (h) {
            sym = dlsym(h, name);
        }
    }
    return sym;
}

static int resolve_gl_funcs(void) {
    if (g_fn.gl_resolved) {
        return g_fn.gl_ok;
    }
    g_fn.gl_resolved = 1;
#define LOAD_GL(f) g_fn.f = (PFN_##f)resolve_gl_sym(#f)
    LOAD_GL(glGetError);
    LOAD_GL(glGetIntegerv);
    LOAD_GL(glGetBooleanv);
    LOAD_GL(glIsEnabled);
    LOAD_GL(glEnable);
    LOAD_GL(glDisable);
    LOAD_GL(glViewport);
    LOAD_GL(glColorMask);
    LOAD_GL(glBlendFuncSeparate);
    LOAD_GL(glBlendEquationSeparate);
    LOAD_GL(glActiveTexture);
    LOAD_GL(glBindTexture);
    LOAD_GL(glGenTextures);
    LOAD_GL(glTexParameteri);
    LOAD_GL(glPixelStorei);
    LOAD_GL(glTexImage2D);
    LOAD_GL(glBindFramebuffer);
    LOAD_GL(glUseProgram);
    LOAD_GL(glCreateShader);
    LOAD_GL(glShaderSource);
    LOAD_GL(glCompileShader);
    LOAD_GL(glGetShaderiv);
    LOAD_GL(glDeleteShader);
    LOAD_GL(glCreateProgram);
    LOAD_GL(glAttachShader);
    LOAD_GL(glBindAttribLocation);
    LOAD_GL(glLinkProgram);
    LOAD_GL(glGetProgramiv);
    LOAD_GL(glDeleteProgram);
    LOAD_GL(glGetUniformLocation);
    LOAD_GL(glUniform1i);
    LOAD_GL(glGenBuffers);
    LOAD_GL(glBindBuffer);
    LOAD_GL(glBufferData);
    LOAD_GL(glEnableVertexAttribArray);
    LOAD_GL(glDisableVertexAttribArray);
    LOAD_GL(glVertexAttribPointer);
    LOAD_GL(glGetVertexAttribiv);
    LOAD_GL(glGetVertexAttribPointerv);
    LOAD_GL(glDrawArrays);
    LOAD_GL(glGenVertexArrays);
    LOAD_GL(glBindVertexArray);
    LOAD_GL(glBindSampler);
#undef LOAD_GL

    g_fn.gl_ok = (g_fn.glGetIntegerv && g_fn.glGetBooleanv && g_fn.glIsEnabled &&
                  g_fn.glEnable && g_fn.glDisable && g_fn.glViewport && g_fn.glColorMask &&
                  g_fn.glBlendFuncSeparate && g_fn.glBlendEquationSeparate &&
                  g_fn.glActiveTexture && g_fn.glBindTexture && g_fn.glGenTextures &&
                  g_fn.glTexParameteri && g_fn.glPixelStorei && g_fn.glTexImage2D &&
                  g_fn.glBindFramebuffer && g_fn.glUseProgram && g_fn.glCreateShader &&
                  g_fn.glShaderSource && g_fn.glCompileShader && g_fn.glGetShaderiv &&
                  g_fn.glDeleteShader && g_fn.glCreateProgram && g_fn.glAttachShader &&
                  g_fn.glBindAttribLocation && g_fn.glLinkProgram && g_fn.glGetProgramiv &&
                  g_fn.glDeleteProgram && g_fn.glGetUniformLocation && g_fn.glUniform1i &&
                  g_fn.glGenBuffers && g_fn.glBindBuffer && g_fn.glBufferData &&
                  g_fn.glEnableVertexAttribArray && g_fn.glDisableVertexAttribArray &&
                  g_fn.glVertexAttribPointer && g_fn.glGetVertexAttribiv &&
                  g_fn.glGetVertexAttribPointerv && g_fn.glDrawArrays);
    return g_fn.gl_ok;
}

static void drain_gl_errors(void) {
    if (!g_fn.glGetError) {
        return;
    }
    for (int i = 0; i < 8; ++i) {
        if (g_fn.glGetError() == 0) {
            break;
        }
    }
}

static uint32_t read_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static int ensure_bezel_loaded(void) {
    if (g_bezel_load_tried) {
        return g_rgba_pixels != NULL;
    }
    g_bezel_load_tried = 1;

    const char *path = getenv("FLUX_BEZEL_RAW");
    if (!path || !path[0]) {
        return 0;
    }
    FILE *fp = fopen(path, "rb");
    if (!fp) {
        return 0;
    }
    uint8_t hdr[16];
    if (fread(hdr, 1, sizeof(hdr), fp) != sizeof(hdr)) {
        fclose(fp);
        return 0;
    }
    if (hdr[0] != 'F' || hdr[1] != 'X' || hdr[2] != 'B' || hdr[3] != 'Z') {
        fclose(fp);
        return 0;
    }
    uint32_t w = read_u32_le(hdr + 4);
    uint32_t h = read_u32_le(hdr + 8);
    if (w < 64 || h < 64 || w > 4096 || h > 4096) {
        fclose(fp);
        return 0;
    }
    size_t byte_len = (size_t)w * (size_t)h * 4u;
    uint8_t *buf = (uint8_t *)malloc(byte_len);
    if (!buf) {
        fclose(fp);
        return 0;
    }
    if (fread(buf, 1, byte_len, fp) != byte_len) {
        free(buf);
        fclose(fp);
        return 0;
    }
    fclose(fp);
    g_rgba_pixels = buf;
    g_rgba_w = w;
    g_rgba_h = h;
    return 1;
}

static GLuint compile_shader(GLenum type, const char *src) {
    GLuint sh = g_fn.glCreateShader(type);
    if (!sh) {
        return 0;
    }
    g_fn.glShaderSource(sh, 1, &src, NULL);
    g_fn.glCompileShader(sh);
    GLint ok = 0;
    g_fn.glGetShaderiv(sh, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        g_fn.glDeleteShader(sh);
        return 0;
    }
    return sh;
}

static int init_gl_resources(EGLContext ctx) {
    memset(&g_gl, 0, sizeof(g_gl));
    g_gl.ctx = ctx;

    static const char *VS_SRC =
        "attribute vec2 a_pos;\n"
        "varying vec2 v_uv;\n"
        "void main() {\n"
        "  v_uv = vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5);\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "}\n";
    static const char *FS_SRC =
        "precision mediump float;\n"
        "varying vec2 v_uv;\n"
        "uniform sampler2D u_tex;\n"
        "void main() {\n"
        "  gl_FragColor = texture2D(u_tex, v_uv);\n"
        "}\n";

    GLuint vs = compile_shader(GL_VERTEX_SHADER, VS_SRC);
    GLuint fs = compile_shader(GL_FRAGMENT_SHADER, FS_SRC);
    if (!vs || !fs) {
        if (vs) g_fn.glDeleteShader(vs);
        if (fs) g_fn.glDeleteShader(fs);
        g_gl.failed = 1;
        return 0;
    }

    GLuint prog = g_fn.glCreateProgram();
    if (!prog) {
        g_fn.glDeleteShader(vs);
        g_fn.glDeleteShader(fs);
        g_gl.failed = 1;
        return 0;
    }
    g_fn.glAttachShader(prog, vs);
    g_fn.glAttachShader(prog, fs);
    g_fn.glBindAttribLocation(prog, 0, "a_pos");
    g_fn.glLinkProgram(prog);
    g_fn.glDeleteShader(vs);
    g_fn.glDeleteShader(fs);

    GLint linked = 0;
    g_fn.glGetProgramiv(prog, GL_LINK_STATUS, &linked);
    if (!linked) {
        g_fn.glDeleteProgram(prog);
        g_gl.failed = 1;
        return 0;
    }

    g_gl.program = prog;
    g_gl.loc_tex = g_fn.glGetUniformLocation(prog, "u_tex");

    /* Fullscreen quad vertices (triangle strip) */
    static const GLfloat QUAD[8] = {
        -1.0f, -1.0f,
         1.0f, -1.0f,
        -1.0f,  1.0f,
         1.0f,  1.0f,
    };

    GLint prev_vbo = 0;
    GLint prev_vao = 0;
    int has_vao = (g_fn.glGenVertexArrays != NULL && g_fn.glBindVertexArray != NULL);
    if (has_vao) {
        g_fn.glGetIntegerv(GL_VERTEX_ARRAY_BINDING, &prev_vao);
        drain_gl_errors();
    }
    g_fn.glGetIntegerv(GL_ARRAY_BUFFER_BINDING, &prev_vbo);

    g_fn.glGenBuffers(1, &g_gl.vbo);
    if (has_vao) {
        g_fn.glGenVertexArrays(1, &g_gl.vao);
        if (g_gl.vao != 0) {
            g_fn.glBindVertexArray(g_gl.vao);
        }
    }
    g_fn.glBindBuffer(GL_ARRAY_BUFFER, g_gl.vbo);
    g_fn.glBufferData(GL_ARRAY_BUFFER, sizeof(QUAD), QUAD, GL_STATIC_DRAW);
    if (g_gl.vao != 0) {
        g_fn.glEnableVertexAttribArray(0);
        g_fn.glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, (const void *)0);
        g_fn.glBindVertexArray((GLuint)prev_vao);
    }
    g_fn.glBindBuffer(GL_ARRAY_BUFFER, (GLuint)prev_vbo);

    /* Upload RGBA8888 texture with unpack state isolated from GLES 3 PBO/row-length */
    GLint prev_active_tex = GL_TEXTURE0;
    GLint prev_tex0 = 0;
    GLint prev_unpack_align = 4;
    GLint prev_unpack_row = 0;
    GLint prev_unpack_skip_rows = 0;
    GLint prev_unpack_skip_px = 0;
    GLint prev_pbo = 0;

    g_fn.glGetIntegerv(GL_ACTIVE_TEXTURE, &prev_active_tex);
    g_fn.glActiveTexture(GL_TEXTURE0);
    g_fn.glGetIntegerv(GL_TEXTURE_BINDING_2D, &prev_tex0);
    g_fn.glGetIntegerv(GL_UNPACK_ALIGNMENT, &prev_unpack_align);
    drain_gl_errors();

    g_fn.glGetIntegerv(GL_PIXEL_UNPACK_BUFFER_BINDING, &prev_pbo);
    int has_pbo_state = (g_fn.glGetError ? g_fn.glGetError() == 0 : 0);
    if (has_pbo_state) {
        g_fn.glGetIntegerv(GL_UNPACK_ROW_LENGTH, &prev_unpack_row);
        g_fn.glGetIntegerv(GL_UNPACK_SKIP_ROWS, &prev_unpack_skip_rows);
        g_fn.glGetIntegerv(GL_UNPACK_SKIP_PIXELS, &prev_unpack_skip_px);
        drain_gl_errors();
        if (prev_pbo != 0) {
            g_fn.glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
        }
        if (prev_unpack_row != 0) {
            g_fn.glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
        }
        if (prev_unpack_skip_rows != 0) {
            g_fn.glPixelStorei(GL_UNPACK_SKIP_ROWS, 0);
        }
        if (prev_unpack_skip_px != 0) {
            g_fn.glPixelStorei(GL_UNPACK_SKIP_PIXELS, 0);
        }
    }
    g_fn.glPixelStorei(GL_UNPACK_ALIGNMENT, 4);

    g_fn.glGenTextures(1, &g_gl.tex);
    g_fn.glBindTexture(GL_TEXTURE_2D, g_gl.tex);
    g_fn.glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    g_fn.glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    g_fn.glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    g_fn.glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    g_fn.glTexImage2D(
        GL_TEXTURE_2D,
        0,
        GL_RGBA,
        (GLsizei)g_rgba_w,
        (GLsizei)g_rgba_h,
        0,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        g_rgba_pixels);

    g_fn.glPixelStorei(GL_UNPACK_ALIGNMENT, prev_unpack_align);
    if (has_pbo_state) {
        if (prev_unpack_row != 0) g_fn.glPixelStorei(GL_UNPACK_ROW_LENGTH, prev_unpack_row);
        if (prev_unpack_skip_rows != 0) g_fn.glPixelStorei(GL_UNPACK_SKIP_ROWS, prev_unpack_skip_rows);
        if (prev_unpack_skip_px != 0) g_fn.glPixelStorei(GL_UNPACK_SKIP_PIXELS, prev_unpack_skip_px);
        if (prev_pbo != 0) g_fn.glBindBuffer(GL_PIXEL_UNPACK_BUFFER, (GLuint)prev_pbo);
    }
    g_fn.glBindTexture(GL_TEXTURE_2D, (GLuint)prev_tex0);
    g_fn.glActiveTexture((GLenum)prev_active_tex);
    drain_gl_errors();

    g_gl.initialized = (g_gl.tex != 0 && g_gl.vbo != 0);
    if (!g_gl.initialized) {
        g_gl.failed = 1;
    }
    return g_gl.initialized;
}

static void draw_bezel_overlay(EGLDisplay dpy, EGLSurface surface) {
    if (!ensure_bezel_loaded()) {
        return;
    }
    const char *hide_flag = getenv("FLUX_BEZEL_HIDE_FLAG");
    if (!hide_flag || !hide_flag[0]) {
        hide_flag = "/tmp/flux-bezel.hide";
    }
    if (access(hide_flag, F_OK) == 0) {
        return;
    }
    if (!g_fn.eglGetCurrentContext || !g_fn.eglQuerySurface) {
        return;
    }
    EGLContext ctx = g_fn.eglGetCurrentContext();
    if (ctx == EGL_NO_CONTEXT) {
        return;
    }
    EGLint sw = 0, sh = 0;
    if (!g_fn.eglQuerySurface(dpy, surface, EGL_WIDTH, &sw) ||
        !g_fn.eglQuerySurface(dpy, surface, EGL_HEIGHT, &sh) ||
        sw < 256 || sh < 256) {
        return;
    }
    if (!resolve_gl_funcs()) {
        return;
    }

    if (g_gl.ctx != ctx) {
        if (!init_gl_resources(ctx)) {
            return;
        }
    } else if (!g_gl.initialized || g_gl.failed) {
        return;
    }

    /* ---- Save complete GLES 2/3 state ---- */
    GLint prev_fbo = 0;
    GLint prev_prog = 0;
    GLint prev_vp[4] = {0, 0, 0, 0};
    GLint prev_active_tex = GL_TEXTURE0;
    GLint prev_tex0 = 0;
    GLint prev_vbo = 0;
    GLint prev_vao = 0;
    GLint prev_sampler0 = 0;
    int saved_sampler = 0;
    GLboolean prev_blend = GL_FALSE;
    GLint prev_blend_src_rgb = GL_SRC_ALPHA;
    GLint prev_blend_dst_rgb = GL_ONE_MINUS_SRC_ALPHA;
    GLint prev_blend_src_a = GL_SRC_ALPHA;
    GLint prev_blend_dst_a = GL_ONE_MINUS_SRC_ALPHA;
    GLint prev_blend_eq_rgb = GL_FUNC_ADD;
    GLint prev_blend_eq_a = GL_FUNC_ADD;
    GLboolean prev_scissor = GL_FALSE;
    GLboolean prev_depth = GL_FALSE;
    GLboolean prev_stencil = GL_FALSE;
    GLboolean prev_cull = GL_FALSE;
    GLboolean prev_dither = GL_FALSE;
    GLboolean prev_color_mask[4] = {GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE};

    /* Fallback GLES 2.0 attrib 0 state when VAO is unavailable */
    GLint prev_a0_enabled = 0;
    GLint prev_a0_size = 4;
    GLint prev_a0_type = GL_FLOAT;
    GLint prev_a0_norm = 0;
    GLint prev_a0_stride = 0;
    GLint prev_a0_vbo = 0;
    void *prev_a0_ptr = NULL;

    g_fn.glGetIntegerv(GL_FRAMEBUFFER_BINDING, &prev_fbo);
    g_fn.glGetIntegerv(GL_CURRENT_PROGRAM, &prev_prog);
    g_fn.glGetIntegerv(GL_VIEWPORT, prev_vp);
    g_fn.glGetIntegerv(GL_ACTIVE_TEXTURE, &prev_active_tex);
    g_fn.glActiveTexture(GL_TEXTURE0);
    g_fn.glGetIntegerv(GL_TEXTURE_BINDING_2D, &prev_tex0);
    g_fn.glGetIntegerv(GL_ARRAY_BUFFER_BINDING, &prev_vbo);

    if (g_fn.glBindSampler) {
        drain_gl_errors();
        g_fn.glGetIntegerv(GL_SAMPLER_BINDING, &prev_sampler0);
        if (!g_fn.glGetError || g_fn.glGetError() == 0) {
            saved_sampler = 1;
        }
    }

    if (g_gl.vao != 0 && g_fn.glBindVertexArray) {
        g_fn.glGetIntegerv(GL_VERTEX_ARRAY_BINDING, &prev_vao);
    } else {
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_ENABLED, &prev_a0_enabled);
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_SIZE, &prev_a0_size);
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_TYPE, &prev_a0_type);
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_NORMALIZED, &prev_a0_norm);
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_STRIDE, &prev_a0_stride);
        g_fn.glGetVertexAttribiv(0, GL_VERTEX_ATTRIB_ARRAY_BUFFER_BINDING, &prev_a0_vbo);
        g_fn.glGetVertexAttribPointerv(0, GL_VERTEX_ATTRIB_ARRAY_POINTER, &prev_a0_ptr);
    }

    prev_blend = g_fn.glIsEnabled(GL_BLEND);
    g_fn.glGetIntegerv(GL_BLEND_SRC_RGB, &prev_blend_src_rgb);
    g_fn.glGetIntegerv(GL_BLEND_DST_RGB, &prev_blend_dst_rgb);
    g_fn.glGetIntegerv(GL_BLEND_SRC_ALPHA, &prev_blend_src_a);
    g_fn.glGetIntegerv(GL_BLEND_DST_ALPHA, &prev_blend_dst_a);
    g_fn.glGetIntegerv(GL_BLEND_EQUATION_RGB, &prev_blend_eq_rgb);
    g_fn.glGetIntegerv(GL_BLEND_EQUATION_ALPHA, &prev_blend_eq_a);

    prev_scissor = g_fn.glIsEnabled(GL_SCISSOR_TEST);
    prev_depth = g_fn.glIsEnabled(GL_DEPTH_TEST);
    prev_stencil = g_fn.glIsEnabled(GL_STENCIL_TEST);
    prev_cull = g_fn.glIsEnabled(GL_CULL_FACE);
    prev_dither = g_fn.glIsEnabled(GL_DITHER);
    g_fn.glGetBooleanv(GL_COLOR_WRITEMASK, prev_color_mask);

    /* ---- Draw fullscreen bezel on default framebuffer ---- */
    if (prev_fbo != 0) {
        g_fn.glBindFramebuffer(GL_FRAMEBUFFER, 0);
    }
    g_fn.glViewport(0, 0, sw, sh);
    if (prev_scissor) g_fn.glDisable(GL_SCISSOR_TEST);
    if (prev_depth) g_fn.glDisable(GL_DEPTH_TEST);
    if (prev_stencil) g_fn.glDisable(GL_STENCIL_TEST);
    if (prev_cull) g_fn.glDisable(GL_CULL_FACE);
    if (prev_dither) g_fn.glDisable(GL_DITHER);
    g_fn.glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    if (!prev_blend) g_fn.glEnable(GL_BLEND);
    g_fn.glBlendEquationSeparate(GL_FUNC_ADD, GL_FUNC_ADD);
    g_fn.glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

    g_fn.glUseProgram(g_gl.program);
    if (saved_sampler && prev_sampler0 != 0) {
        g_fn.glBindSampler(0, 0);
    }
    g_fn.glBindTexture(GL_TEXTURE_2D, g_gl.tex);
    if (g_gl.loc_tex >= 0) {
        g_fn.glUniform1i(g_gl.loc_tex, 0);
    }

    if (g_gl.vao != 0 && g_fn.glBindVertexArray) {
        g_fn.glBindVertexArray(g_gl.vao);
        g_fn.glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
        g_fn.glBindVertexArray((GLuint)prev_vao);
    } else {
        g_fn.glBindBuffer(GL_ARRAY_BUFFER, g_gl.vbo);
        g_fn.glEnableVertexAttribArray(0);
        g_fn.glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, (const void *)0);
        g_fn.glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

        g_fn.glBindBuffer(GL_ARRAY_BUFFER, (GLuint)prev_a0_vbo);
        g_fn.glVertexAttribPointer(
            0,
            prev_a0_size,
            (GLenum)prev_a0_type,
            (GLboolean)prev_a0_norm,
            prev_a0_stride,
            prev_a0_ptr);
        if (!prev_a0_enabled) {
            g_fn.glDisableVertexAttribArray(0);
        }
    }

    /* ---- Restore GLES 2/3 state ---- */
    g_fn.glBindBuffer(GL_ARRAY_BUFFER, (GLuint)prev_vbo);
    g_fn.glBindTexture(GL_TEXTURE_2D, (GLuint)prev_tex0);
    if (saved_sampler && prev_sampler0 != 0) {
        g_fn.glBindSampler(0, (GLuint)prev_sampler0);
    }
    g_fn.glActiveTexture((GLenum)prev_active_tex);
    g_fn.glUseProgram((GLuint)prev_prog);
    g_fn.glBlendFuncSeparate(
        (GLenum)prev_blend_src_rgb,
        (GLenum)prev_blend_dst_rgb,
        (GLenum)prev_blend_src_a,
        (GLenum)prev_blend_dst_a);
    g_fn.glBlendEquationSeparate((GLenum)prev_blend_eq_rgb, (GLenum)prev_blend_eq_a);
    if (!prev_blend) g_fn.glDisable(GL_BLEND);
    g_fn.glColorMask(prev_color_mask[0], prev_color_mask[1], prev_color_mask[2], prev_color_mask[3]);
    if (prev_scissor) g_fn.glEnable(GL_SCISSOR_TEST);
    if (prev_depth) g_fn.glEnable(GL_DEPTH_TEST);
    if (prev_stencil) g_fn.glEnable(GL_STENCIL_TEST);
    if (prev_cull) g_fn.glEnable(GL_CULL_FACE);
    if (prev_dither) g_fn.glEnable(GL_DITHER);
    g_fn.glViewport(prev_vp[0], prev_vp[1], prev_vp[2], prev_vp[3]);
    if (prev_fbo != 0) {
        g_fn.glBindFramebuffer(GL_FRAMEBUFFER, (GLuint)prev_fbo);
    }
    drain_gl_errors();
}

/* ---- Exported EGL interposition entry points ---- */

EGLBoolean eglSwapBuffers(EGLDisplay dpy, EGLSurface surface) {
    resolve_egl_funcs();
    if (!g_fn.eglSwapBuffers) {
        return EGL_FALSE;
    }
    if (!g_in_swap) {
        g_in_swap = 1;
        draw_bezel_overlay(dpy, surface);
        EGLBoolean ret = g_fn.eglSwapBuffers(dpy, surface);
        g_in_swap = 0;
        return ret;
    }
    return g_fn.eglSwapBuffers(dpy, surface);
}

EGLBoolean eglSwapBuffersWithDamageKHR(
    EGLDisplay dpy,
    EGLSurface surface,
    const EGLint *rects,
    EGLint n_rects) {
    resolve_egl_funcs();
    if (!g_fn.eglSwapBuffersWithDamageKHR) {
        return eglSwapBuffers(dpy, surface);
    }
    if (!g_in_swap) {
        g_in_swap = 1;
        draw_bezel_overlay(dpy, surface);
        /* Pass full-surface damage (NULL, 0) so the bezel border is always composited */
        EGLBoolean ret = g_fn.eglSwapBuffersWithDamageKHR(dpy, surface, NULL, 0);
        g_in_swap = 0;
        return ret;
    }
    return g_fn.eglSwapBuffersWithDamageKHR(dpy, surface, rects, n_rects);
}

EGLBoolean eglSwapBuffersWithDamageEXT(
    EGLDisplay dpy,
    EGLSurface surface,
    const EGLint *rects,
    EGLint n_rects) {
    resolve_egl_funcs();
    if (!g_fn.eglSwapBuffersWithDamageEXT) {
        return eglSwapBuffers(dpy, surface);
    }
    if (!g_in_swap) {
        g_in_swap = 1;
        draw_bezel_overlay(dpy, surface);
        EGLBoolean ret = g_fn.eglSwapBuffersWithDamageEXT(dpy, surface, NULL, 0);
        g_in_swap = 0;
        return ret;
    }
    return g_fn.eglSwapBuffersWithDamageEXT(dpy, surface, rects, n_rects);
}

EGLFuncPtr eglGetProcAddress(const char *procname) {
    resolve_egl_funcs();
    if (procname) {
        if (strcmp(procname, "eglSwapBuffers") == 0) {
            return (EGLFuncPtr)eglSwapBuffers;
        }
        if (strcmp(procname, "eglSwapBuffersWithDamageKHR") == 0) {
            return g_fn.eglSwapBuffersWithDamageKHR ? (EGLFuncPtr)eglSwapBuffersWithDamageKHR : NULL;
        }
        if (strcmp(procname, "eglSwapBuffersWithDamageEXT") == 0) {
            return g_fn.eglSwapBuffersWithDamageEXT ? (EGLFuncPtr)eglSwapBuffersWithDamageEXT : NULL;
        }
    }
    if (!g_fn.eglGetProcAddress) {
        return NULL;
    }
    return g_fn.eglGetProcAddress(procname);
}
