#ifndef __aarch64__
#error "This diagnostic must be built for AArch64."
#endif

#include <dlfcn.h>
#include <jni.h>
#include <pthread.h>
#include <string.h>

static pthread_barrier_t pending;

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm;
    (void)reserved;
    return pthread_barrier_init(&pending, NULL, 2) == 0 ? JNI_VERSION_1_6 : JNI_ERR;
}

JNIEXPORT jstring JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_loaderWorker(JNIEnv *env, jclass type,
                                                               jint index) {
    (void)type;
    const char *name = index ? "tapshift_absent_function" : "libtapshift_absent.so";
    dlerror();
    void *found = index ? dlsym(RTLD_DEFAULT, name) : dlopen(name, RTLD_NOW | RTLD_LOCAL);

    // Both failures must be pending before either thread consumes its own.
    int rc = pthread_barrier_wait(&pending);
    const char *error = dlerror();
    const char *status = "pass";
    if (rc != 0 && rc != PTHREAD_BARRIER_SERIAL_THREAD) status = "barrier failed";
    else if (found) status = "unexpected success";
    else if (!error || !*error) status = "missing dlerror";
    else if (!strstr(error, name)) status = "wrong dlerror name";
    else if (dlerror()) status = "dlerror not cleared";
    if (found && !index) dlclose(found);
    return (*env)->NewStringUTF(env, status);
}
