#ifndef __aarch64__
#error "This diagnostic must be built for AArch64."
#endif

#include <errno.h>
#include <jni.h>
#include <pthread.h>
#include <stdint.h>
#include <time.h>

#define INITIAL UINT64_C(0x9e3779b97f4a7c15)

// Each instrumentation invocation runs in its own process. Two Java callers
// each start one native thread. Keep shared state alive even on a timeout.
enum { THREADS = 4 };
static _Thread_local volatile uint64_t marker = INITIAL;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;
static unsigned arrivals, generation;
static const char *failure;
static uintptr_t markers[THREADS], errors[THREADS];

// A plain pthread barrier would never release the other threads if one
// failed to start. Publish the first failure and wake all participants.
static const char *rendezvous(const struct timespec *deadline, const char *error) {
    pthread_mutex_lock(&lock);
    unsigned phase = generation;
    if (!failure && error) {
        failure = error;
    }
    if (++arrivals == THREADS) {
        arrivals = 0;
        ++generation;
    }
    if (failure || phase != generation) {
        pthread_cond_broadcast(&changed);
    } else {
        while (!failure && phase == generation) {
            if (pthread_cond_timedwait(&changed, &lock, deadline) != 0) {
                failure = "TLS rendezvous failed or timed out";
                pthread_cond_broadcast(&changed);
            }
        }
    }
    const char *result = failure;
    pthread_mutex_unlock(&lock);
    return result;
}

struct worker {
    unsigned id;
    unsigned rounds;
};

// Do a fresh ELF TLS lookup and call __errno after each handoff. Inlining
// would let Clang reuse the addresses computed before the loop.
__attribute__((noinline))
static const char *check_slots(unsigned id, uint64_t expected, int token) {
    if ((uintptr_t)&marker != markers[id] || marker != expected) return "ELF TLS changed";
    if ((uintptr_t)&errno != errors[id] || *(volatile int *)&errno != token) return "errno changed";
    return NULL;
}

static const char *exercise(struct worker worker) {
    struct timespec deadline;
    if (clock_gettime(CLOCK_REALTIME, &deadline) != 0) {
        return rendezvous(NULL, "clock_gettime");
    }
    deadline.tv_sec += 8;
    unsigned id = worker.id;
    markers[id] = (uintptr_t)&marker;
    errors[id] = (uintptr_t)&errno;
    const char *error = rendezvous(&deadline, marker == INITIAL ? NULL : "ELF TLS initializer");
    if (error) return error;
    for (unsigned j = 0; j < THREADS; ++j) {
        if (j != id && markers[j] == markers[id]) error = "shared ELF TLS address";
        if (j != id && errors[j] == errors[id]) error = "shared errno address";
    }
    // Validate address isolation before any participant mutates a slot.
    error = rendezvous(&deadline, error);
    if (error) return error;
    for (unsigned round = 0; round < worker.rounds; ++round) {
        int token = 1 + (int)(round * THREADS + id);
        uint64_t expected = INITIAL * (uint64_t)token;
        marker = expected;
        *(volatile int *)&errno = token;
        if ((round & 63) == 63) {
            error = rendezvous(&deadline, NULL);
            if (error) return error;
        }
        error = check_slots(id, expected, token);
        if (error) return rendezvous(&deadline, error);
    }
    return NULL;
}

static void *native_worker(void *arg) {
    return (void *)exercise(*(const struct worker *)arg);
}

JNIEXPORT jstring JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_tlsWorker(JNIEnv *env, jclass type,
                                                            jint index, jint rounds) {
    (void)type;
    if (index < 0 || index >= 2 || rounds != 4096) {
        return (*env)->NewStringUTF(env, "invalid TLS parameters");
    }
    static struct worker children[2];
    children[index] = (struct worker){(unsigned)index + 2, (unsigned)rounds};
    pthread_t thread;
    const char *error;
    if (pthread_create(&thread, NULL, native_worker, &children[index]) != 0) {
        error = rendezvous(NULL, "pthread_create");
    } else {
        error = exercise((struct worker){(unsigned)index, (unsigned)rounds});
        void *child_error = NULL;
        if (pthread_join(thread, &child_error) != 0) error = "pthread_join";
        if (!error) error = child_error;
    }
    return (*env)->NewStringUTF(env, error ? error : "pass");
}
