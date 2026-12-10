#ifndef TAPSHIFT_GRAPHICS_JNI_H
#define TAPSHIFT_GRAPHICS_JNI_H

#include <jni.h>
#include <stdbool.h>
#include <strings.h>
#include <string.h>

#ifndef __aarch64__
#error "This diagnostic must be built for AArch64."
#endif

static inline void result_string(JNIEnv *env, jobject bundle, jmethodID put,
                                 const char *key, const char *value) {
    jstring name = (*env)->NewStringUTF(env, key);
    jstring text = (*env)->NewStringUTF(env, value);
    if (name && text) {
        (*env)->CallVoidMethod(env, bundle, put, name, text);
    }
    (*env)->DeleteLocalRef(env, name);
    (*env)->DeleteLocalRef(env, text);
}

static inline jmethodID bundle_put_string(JNIEnv *env, jobject bundle) {
    jclass type = (*env)->GetObjectClass(env, bundle);
    if (!type) {
        return NULL;
    }
    jmethodID put = (*env)->GetMethodID(env, type, "putString",
                                       "(Ljava/lang/String;Ljava/lang/String;)V");
    (*env)->DeleteLocalRef(env, type);
    return put;
}

static inline bool software_renderer(const char *renderer) {
    static const char *names[] = {
        "llvmpipe", "softpipe", "swiftshader", "software", "lavapipe", "swrast",
        "microsoft basic render", "swr rasterizer",
    };
    for (unsigned i = 0; i < sizeof names / sizeof *names; ++i) {
        const size_t length = strlen(names[i]);
        for (const char *match = renderer; *match; ++match) {
            if (strncasecmp(match, names[i], length) == 0) {
                return true;
            }
        }
    }
    return false;
}

#endif
