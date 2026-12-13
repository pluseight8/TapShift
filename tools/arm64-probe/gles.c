#include "graphics_jni.h"

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <android/hardware_buffer.h>
#include <stdint.h>
#include <stdio.h>

static bool rgba_buffer(EGLDisplay display, uint64_t cpu_usage, char *error, size_t error_size) {
    enum { WIDTH = 220, HEIGHT = 4 };
    static const uint8_t expected[] = {23, 115, 209, 255};
    AHardwareBuffer_Desc desc = {
        .width = WIDTH,
        .height = HEIGHT,
        .layers = 1,
        .format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
        .usage = cpu_usage | AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE |
                 AHARDWAREBUFFER_USAGE_GPU_FRAMEBUFFER,
    };
    AHardwareBuffer *buffer = NULL;
    EGLImageKHR image = EGL_NO_IMAGE_KHR;
    GLuint renderbuffer = 0;
    GLuint framebuffer = 0;
    const char *phase = "AHardwareBuffer_allocate";
    PFNEGLDESTROYIMAGEKHRPROC destroy_image =
        (PFNEGLDESTROYIMAGEKHRPROC)eglGetProcAddress("eglDestroyImageKHR");
    PFNEGLGETNATIVECLIENTBUFFERANDROIDPROC native_buffer =
        (PFNEGLGETNATIVECLIENTBUFFERANDROIDPROC)eglGetProcAddress("eglGetNativeClientBufferANDROID");
    PFNEGLCREATEIMAGEKHRPROC create_image =
        (PFNEGLCREATEIMAGEKHRPROC)eglGetProcAddress("eglCreateImageKHR");
    PFNGLEGLIMAGETARGETRENDERBUFFERSTORAGEOESPROC image_target =
        (PFNGLEGLIMAGETARGETRENDERBUFFERSTORAGEOESPROC)eglGetProcAddress(
            "glEGLImageTargetRenderbufferStorageOES");
    if (!native_buffer || !create_image || !destroy_image || !image_target) {
        snprintf(error, error_size, "Missing EGL or GLES entry points for an Android hardware buffer");
        return false;
    }

    int status = AHardwareBuffer_allocate(&desc, &buffer);
    if (status != 0) {
        goto failed;
    }
    phase = "eglGetNativeClientBufferANDROID";
    EGLClientBuffer client = native_buffer(buffer);
    if (!client) {
        status = eglGetError();
        goto failed;
    }
    phase = "eglCreateImageKHR";
    image = create_image(display, EGL_NO_CONTEXT, EGL_NATIVE_BUFFER_ANDROID, client, NULL);
    if (image == EGL_NO_IMAGE_KHR) {
        status = eglGetError();
        goto failed;
    }

    glGenRenderbuffers(1, &renderbuffer);
    glBindRenderbuffer(GL_RENDERBUFFER, renderbuffer);
    image_target(GL_RENDERBUFFER, image);
    glGenFramebuffers(1, &framebuffer);
    glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, renderbuffer);
    phase = "Attach RGBA buffer to the GLES framebuffer";
    status = glGetError();
    if (status != GL_NO_ERROR) {
        goto failed;
    }
    phase = "glCheckFramebufferStatus";
    status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
    if (status != GL_FRAMEBUFFER_COMPLETE) {
        goto failed;
    }

    glDisable(GL_DITHER);
    glClearColor(expected[0] / 255.0f, expected[1] / 255.0f, expected[2] / 255.0f, 1.0f);
    glClear(GL_COLOR_BUFFER_BIT);
    glFinish();
    phase = "GPU clear";
    status = glGetError();
    if (status != GL_NO_ERROR) {
        goto failed;
    }

    void *pixels = NULL;
    phase = "CPU lock after GPU render";
    status = AHardwareBuffer_lock(buffer, cpu_usage, -1, NULL, &pixels);
    if (status != 0) {
        goto failed;
    }
    AHardwareBuffer_describe(buffer, &desc);
    if (!pixels || desc.width != WIDTH || desc.height != HEIGHT || desc.stride < WIDTH) {
        snprintf(error, error_size, "Invalid CPU buffer geometry (%ux%u, stride %u)",
                 desc.width, desc.height, desc.stride);
    } else {
        for (unsigned y = 0; y < HEIGHT && !*error; ++y) {
            const uint8_t *row = (const uint8_t *)pixels + (size_t)y * desc.stride * sizeof expected;
            for (unsigned x = 0; x < WIDTH; ++x) {
                const uint8_t *pixel = row + x * sizeof expected;
                if (memcmp(pixel, expected, sizeof expected) != 0) {
                    snprintf(error, error_size, "Pixel (%u,%u): got RGBA %u,%u,%u,%u", x, y,
                             (unsigned)pixel[0], (unsigned)pixel[1],
                             (unsigned)pixel[2], (unsigned)pixel[3]);
                    break;
                }
            }
        }
    }
    phase = "CPU unlock";
    status = AHardwareBuffer_unlock(buffer, NULL);
    if (status == 0 || *error) {
        goto cleanup;
    }

failed:
    snprintf(error, error_size, "%s failed with %d", phase, status);
cleanup:
    if (framebuffer) glDeleteFramebuffers(1, &framebuffer);
    if (renderbuffer) glDeleteRenderbuffers(1, &renderbuffer);
    if (image != EGL_NO_IMAGE_KHR) destroy_image(display, image);
    if (buffer) AHardwareBuffer_release(buffer);
    return !*error;
}

static bool rgba_readback(JNIEnv *env, jobject bundle, jmethodID put, EGLDisplay display) {
    char rarely_error[128] = {0};
    char often_error[128] = {0};
    bool rarely = rgba_buffer(display, AHARDWAREBUFFER_USAGE_CPU_READ_RARELY,
                              rarely_error, sizeof rarely_error);
    bool often = rgba_buffer(display, AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN,
                             often_error, sizeof often_error);
    result_string(env, bundle, put, "tapshift_cpu_read_rarely", rarely ? "pass" : "fail");
    result_string(env, bundle, put, "tapshift_cpu_read_often", often ? "pass" : "fail");
    if (!rarely) result_string(env, bundle, put, "cpu_read_rarely_error", rarely_error);
    if (!often) result_string(env, bundle, put, "cpu_read_often_error", often_error);
    return rarely && often;
}

static jboolean run_gles(JNIEnv *env, jobject bundle, bool rgba) {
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
    const char *error_key = rgba ? "rgba_error" : "gles_error";
    bool passed = false;
    char detail[128];

    if (display == EGL_NO_DISPLAY || eglInitialize(display, NULL, NULL) != EGL_TRUE) {
        snprintf(detail, sizeof detail, "Could not initialize EGL (0x%x)", eglGetError());
        result_string(env, bundle, put, error_key, detail);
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
    bool software = software_renderer(renderer) || software_renderer(vendor);
    result_string(env, bundle, put, "gles_software", software ? "true" : "false");
    if (software) {
        failure = "OpenGL ES selected a software renderer";
        goto cleanup;
    }
    if (rgba) {
        passed = rgba_readback(env, bundle, put, display);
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
        passed = true;
    }

cleanup:
    if (failure) {
        result_string(env, bundle, put, error_key, failure);
    }
    bool released = eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    if (context != EGL_NO_CONTEXT && !eglDestroyContext(display, context)) released = false;
    if (surface != EGL_NO_SURFACE && !eglDestroySurface(display, surface)) released = false;
    if (!eglTerminate(display)) released = false;
    if (passed && !released) {
        result_string(env, bundle, put, error_key, "Could not release EGL resources");
        return JNI_FALSE;
    }
    return passed ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_glesReadback(
    JNIEnv *env, jclass type, jobject bundle) {
    (void)type;
    return run_gles(env, bundle, false);
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_rgbaReadback(
    JNIEnv *env, jclass type, jobject bundle) {
    (void)type;
    return run_gles(env, bundle, true);
}
