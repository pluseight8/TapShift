/* Present an ES3 draw to an actual Android Surface, not a pbuffer. */
#include "graphics_jni.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <android/native_window_jni.h>
#include <stdio.h>

static bool add_shader(GLuint program, GLenum kind, const char *src, char *error, size_t size) {
    GLuint shader = glCreateShader(kind);
    if (!shader) return false;
    glShaderSource(shader, 1, &src, NULL);
    glCompileShader(shader);
    GLint ok = 0;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &ok);
    if (ok) glAttachShader(program, shader);
    else glGetShaderInfoLog(shader, size, NULL, error);
    glDeleteShader(shader);
    return ok;
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_presentGles(
        JNIEnv *env, jclass type, jobject result, jobject surface, jobject observer,
        jint frames, jboolean each) {
    (void)type;
    static const char vertex[] =
        "#version 300 es\n"
        "void main() {\n"
        "  vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);\n"
        "  gl_Position = vec4(p*2.0-1.0, 0.0, 1.0);\n"
        "}\n";
    static const char fragment[] =
        "#version 300 es\n"
        "precision highp float;\n"
        "uniform vec2 marker;\n"
        "out vec4 colour;\n"
        "void main() {\n"
        "  float right = step(marker.x, gl_FragCoord.x);\n"
        "  colour = vec4(marker.y, 1.0-right, right, 1.0);\n"
        "}\n";
    jmethodID put = bundle_put_string(env, result);
    if (!put) return JNI_FALSE;
    jclass cls = (*env)->GetObjectClass(env, observer);
    if (!cls) return JNI_FALSE;
    jmethodID check = (*env)->GetMethodID(env, cls, "verify", "(I)V");
    (*env)->DeleteLocalRef(env, cls);
    if (!check) return JNI_FALSE;

    const EGLint attribs[] = {
        EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT_KHR,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE,
    };
    const EGLint context_attribs[] = { EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE };
    ANativeWindow *window = ANativeWindow_fromSurface(env, surface);
    EGLDisplay display = EGL_NO_DISPLAY;
    EGLSurface target = EGL_NO_SURFACE;
    EGLContext context = EGL_NO_CONTEXT;
    EGLConfig config;
    EGLint count = 0;
    GLuint program = 0;
    bool initialized = false, bound = false, passed = false;
    char detail[256] = {0};
    const char *step = "ANativeWindow_fromSurface";
    if (!window) goto cleanup;
    step = "eglInitialize";
    display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if (display == EGL_NO_DISPLAY || !eglInitialize(display, NULL, NULL)) goto cleanup;
    initialized = true;
    step = "ES3 RGBA window configuration";
    if (!eglChooseConfig(display, attribs, &config, 1, &count) || !count) goto cleanup;
    step = "eglCreateWindowSurface";
    target = eglCreateWindowSurface(display, config, window, NULL);
    if (target == EGL_NO_SURFACE) goto cleanup;
    step = "eglCreateContext";
    context = eglCreateContext(display, config, EGL_NO_CONTEXT, context_attribs);
    if (context == EGL_NO_CONTEXT || !eglMakeCurrent(display, target, target, context)) goto cleanup;
    bound = true;
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    step = "ES3 hardware renderer";
    if (!renderer || !*renderer || software_renderer(renderer)) goto cleanup;
    result_string(env, result, put, "egl_window_renderer", renderer);
    int w = ANativeWindow_getWidth(window);
    int h = ANativeWindow_getHeight(window);
    step = "ANativeWindow dimensions";
    if (w < 2 || h < 2) goto cleanup;
    step = "ES3 shader compilation";
    program = glCreateProgram();
    if (!program || !add_shader(program, GL_VERTEX_SHADER, vertex, detail, sizeof detail)
            || !add_shader(program, GL_FRAGMENT_SHADER, fragment, detail, sizeof detail)) goto cleanup;
    step = "ES3 program link";
    glLinkProgram(program);
    GLint ok = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    if (!ok) {
        glGetProgramInfoLog(program, sizeof detail, NULL, detail);
        goto cleanup;
    }
    glUseProgram(program);
    GLint marker = glGetUniformLocation(program, "marker");
    if (marker < 0) goto cleanup;
    glViewport(0, 0, w, h);
    glDisable(GL_DITHER);
    for (jint i = 0; i < frames; ++i) {
        glUniform2f(marker, (float)(w / 2), (float)(i + 1) / 255.0f);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        GLenum err = glGetError();
        if (err != GL_NO_ERROR) {
            snprintf(detail, sizeof detail, "glDrawArrays failed (0x%x)", err);
            goto cleanup;
        }
        step = "eglSwapBuffers";
        if (!eglSwapBuffers(display, target)) goto cleanup;
        if (each || i + 1 == frames) (*env)->CallVoidMethod(env, observer, check, i);
        if ((*env)->ExceptionCheck(env)) goto cleanup;
    }
    passed = true;
cleanup:
    if (!passed && !detail[0]) {
        snprintf(detail, sizeof detail, "%s failed (EGL 0x%x)", step, eglGetError());
    }
    bool released = true;
    if (program) glDeleteProgram(program);
    if (bound && !eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT)) released = false;
    if (context != EGL_NO_CONTEXT && !eglDestroyContext(display, context)) released = false;
    if (target != EGL_NO_SURFACE && !eglDestroySurface(display, target)) released = false;
    if (initialized && !eglTerminate(display)) released = false;
    if (window) ANativeWindow_release(window);
    if ((*env)->ExceptionCheck(env)) return JNI_FALSE;
    if (!passed || !released) {
        result_string(env, result, put, "egl_window_error", passed ? "EGL cleanup failed" : detail);
        return JNI_FALSE;
    }
    return JNI_TRUE;
}
