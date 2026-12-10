#include "graphics_jni.h"

#include <EGL/egl.h>
#include <GLES2/gl2.h>
#include <stdio.h>

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_glesReadback(
    JNIEnv *env, jclass type, jobject bundle) {
    (void)type;
    jmethodID put = bundle_put_string(env, bundle);
    if (!put) {
        return JNI_FALSE;
    }

    const EGLint config_attribs[] = {
        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE,
    };
    const EGLint surface_attribs[] = { EGL_WIDTH, 2, EGL_HEIGHT, 2, EGL_NONE };
    const EGLint context_attribs[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
    EGLDisplay display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    EGLSurface surface = EGL_NO_SURFACE;
    EGLContext context = EGL_NO_CONTEXT;
    EGLConfig config;
    EGLint config_count = 0;
    const char *failure = NULL;
    char detail[128];

    if (display == EGL_NO_DISPLAY || eglInitialize(display, NULL, NULL) != EGL_TRUE) {
        snprintf(detail, sizeof detail, "Could not initialize EGL (0x%x)", eglGetError());
        result_string(env, bundle, put, "gles_error", detail);
        return JNI_FALSE;
    }
    if (eglChooseConfig(display, config_attribs, &config, 1, &config_count) != EGL_TRUE || config_count == 0) {
        failure = "EGL did not provide an RGBA8 pbuffer configuration";
        goto cleanup;
    }
    if (eglBindAPI(EGL_OPENGL_ES_API) != EGL_TRUE) {
        failure = "eglBindAPI failed";
        goto cleanup;
    }
    surface = eglCreatePbufferSurface(display, config, surface_attribs);
    context = eglCreateContext(display, config, EGL_NO_CONTEXT, context_attribs);
    if (surface == EGL_NO_SURFACE || context == EGL_NO_CONTEXT ||
        eglMakeCurrent(display, surface, surface, context) != EGL_TRUE) {
        failure = "Could not make an EGL pbuffer context current";
        goto cleanup;
    }

    const char *vendor = (const char *)glGetString(GL_VENDOR);
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    const char *version = (const char *)glGetString(GL_VERSION);
    if (!vendor || !*vendor || !renderer || !*renderer || !version || !*version) {
        failure = "OpenGL ES did not identify its renderer";
        goto cleanup;
    }
    result_string(env, bundle, put, "gles_vendor", vendor);
    result_string(env, bundle, put, "gles_renderer", renderer);
    result_string(env, bundle, put, "gles_version", version);
    if (software_renderer(renderer) || software_renderer(vendor)) {
        failure = "OpenGL ES selected a software renderer";
        goto cleanup;
    }

    static const GLubyte expected[] = {
        255, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 255, 0, 0, 255,
    };
    GLubyte pixels[sizeof expected] = {0};
    glDisable(GL_DITHER);
    glClearColor(0, 1, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glEnable(GL_SCISSOR_TEST);
    glClearColor(1, 0, 0, 1);
    glScissor(0, 0, 1, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glScissor(1, 1, 1, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glReadPixels(0, 0, 2, 2, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    GLenum error = glGetError();
    if (error != GL_NO_ERROR) {
        snprintf(detail, sizeof detail, "OpenGL ES clear/readback failed (0x%x)", error);
        failure = detail;
    } else if (memcmp(pixels, expected, sizeof expected) != 0) {
        failure = "OpenGL ES readback differs from the expected pixels";
    } else {
        result_string(env, bundle, put, "gles_readback", "16");
    }

cleanup:
    if (failure) {
        result_string(env, bundle, put, "gles_error", failure);
    }
    eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    if (context != EGL_NO_CONTEXT) eglDestroyContext(display, context);
    if (surface != EGL_NO_SURFACE) eglDestroySurface(display, surface);
    eglTerminate(display);
    return failure ? JNI_FALSE : JNI_TRUE;
}
