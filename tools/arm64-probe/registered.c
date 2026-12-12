#ifndef __aarch64__
#error "This diagnostic must be built for AArch64."
#endif

#include <jni.h>
#include <stdint.h>

#define STEP UINT64_C(0x9e3779b97f4a7c15)
#define MULTIPLIER UINT64_C(0xd6e8feb86659fd93)

static jlong mix(uint64_t seed, jint rounds) {
    uint64_t value = seed + STEP + (uint64_t)rounds;
    return (jlong)(((value >> 17) | (value << 47)) * MULTIPLIER);
}

static jlong JNICALL registered(JNIEnv *env, jclass type, jlong seed, jint rounds) {
    (void)env;
    (void)type;
    return mix((uint64_t)seed, rounds);
}

// Same Java descriptor, but CriticalNative receives no JNIEnv or class.
static jlong critical(jlong seed, jint rounds) {
    return mix((uint64_t)seed ^ MULTIPLIER, rounds);
}

// Leave this method out of RegisterNatives so ART must resolve it by name.
JNIEXPORT jlong JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_criticalByName(jlong seed, jint rounds) {
    return mix((uint64_t)seed ^ STEP, rounds);
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)reserved;
    JNIEnv *env;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) {
        return JNI_ERR;
    }
    jclass type = (*env)->FindClass(env, "io/github/pluseight8/tapshiftarm64/Arm64Probe");
    if (!type) {
        return JNI_ERR;
    }
    const JNINativeMethod normal_method = {"registered", "(JI)J", (void *)registered};
    const JNINativeMethod critical_method = {"critical", "(JI)J", (void *)critical};
    if ((*env)->RegisterNatives(env, type, &normal_method, 1) != JNI_OK ||
        (*env)->RegisterNatives(env, type, &critical_method, 1) != JNI_OK) {
        return JNI_ERR;
    }
    return JNI_VERSION_1_6;
}
