// Check calls across the native bridge on a dedicated Android looper.
// The samples are Android scheduling times, not presentation timestamps.
#include "graphics_jni.h"
#include <android/choreographer.h>
#include <android/looper.h>
#include <inttypes.h>
#include <pthread.h>
#include <stdio.h>
#include <time.h>

enum { INTERVALS = 120 };

typedef struct {
    bool vsync;
    unsigned count;
    int64_t first, previous, longest;
    const char *error;
} Samples;

static void tick(int64_t timestamp, void *data) {
    Samples *s = data;
    if (timestamp <= s->previous) {
        s->error = "Non-monotonic frame time";
        return;
    }
    if (!s->count) s->first = timestamp;
    else if (timestamp - s->previous > s->longest) s->longest = timestamp - s->previous;
    s->previous = timestamp;
    s->count++;
}

static void timeline(const AChoreographerFrameCallbackData *frame, void *data) {
    Samples *s = data;
    if (!frame) {
        s->error = "Missing frame data";
        return;
    }
    size_t index = AChoreographerFrameCallbackData_getPreferredFrameTimelineIndex(frame);
    if (index >= AChoreographerFrameCallbackData_getFrameTimelinesLength(frame)) {
        s->error = "Invalid preferred timeline";
        return;
    }
    int64_t start = AChoreographerFrameCallbackData_getFrameTimeNanos(frame);
    int64_t deadline = AChoreographerFrameCallbackData_getFrameTimelineDeadlineNanos(frame, index);
    int64_t present = AChoreographerFrameCallbackData_getFrameTimelineExpectedPresentationTimeNanos(frame, index);
    if (present <= start || deadline > present) {
        s->error = "Inconsistent frame timing";
        return;
    }
    tick(start, data);
}

static int64_t now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static void *collect(void *data) {
    Samples *s = data;
    AChoreographer *c = ALooper_prepare(0) ? AChoreographer_getInstance() : NULL;
    if (!c) {
        s->error = "No choreographer";
        return NULL;
    }
    const int64_t end = now_ms() + 7000;
    while (!s->error && s->count <= INTERVALS) {
        unsigned n = s->count;
        if (s->vsync) AChoreographer_postVsyncCallback(c, timeline, s);
        else AChoreographer_postFrameCallback64(c, tick, s);
        while (!s->error && n == s->count) {
            if (now_ms() >= end || ALooper_pollOnce(150, NULL, NULL, NULL) == ALOOPER_POLL_ERROR) {
                s->error = "Looper failed or timed out";
            }
        }
    }
    return NULL;
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_frameClock(
        JNIEnv *env, jclass type, jobject bundle, jboolean vsync) {
    (void)type;
    jmethodID put = bundle_put_string(env, bundle);
    if (!put) return JNI_FALSE;
    Samples s = {.vsync = vsync};
    pthread_t thread;
    if (pthread_create(&thread, NULL, collect, &s)) return JNI_FALSE;
    if (pthread_join(thread, NULL)) return JNI_FALSE;
    char value[32];
    snprintf(value, sizeof value, "%u", s.count);
    result_string(env, bundle, put, "clock_samples", value);
    if (s.error) {
        result_string(env, bundle, put, "clock_error", s.error);
        return JNI_FALSE;
    }
    snprintf(value, sizeof value, "%" PRId64, s.previous - s.first);
    result_string(env, bundle, put, "clock_span_ns", value);
    snprintf(value, sizeof value, "%" PRId64, s.longest);
    result_string(env, bundle, put, "clock_max_interval_ns", value);
    return s.count == INTERVALS + 1;
}
