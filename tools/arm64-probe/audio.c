/* Playback only. Check both direct writes and the host-to-ARM64 audio callback
 * with the same silent 48 kHz stereo stream. No input device is opened. */
#include "graphics_jni.h"
#include <aaudio/AAudio.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdio.h>
#include <time.h>

enum { RATE = 48000, CHANNELS = 2, CHUNK = 512 };

static aaudio_data_callback_result_t fill(AAudioStream *stream, void *state, void *pcm,
                                          int32_t count) {
    (void)stream;
    if (!state || !pcm || count <= 0) return AAUDIO_CALLBACK_RESULT_STOP;
    memset(pcm, 0, (size_t)count * CHANNELS * sizeof(int16_t));
    atomic_fetch_add_explicit((_Atomic int32_t *)state, count, memory_order_relaxed);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static int64_t now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static void field(JNIEnv *env, jobject bundle, jmethodID put, const char *name, int64_t n) {
    char value[32];
    snprintf(value, sizeof value, "%" PRId64, n);
    result_string(env, bundle, put, name, value);
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_audioOutput(
        JNIEnv *env, jclass type, jobject bundle, jboolean callback) {
    (void)type;
    jmethodID put = bundle_put_string(env, bundle);
    if (!put) return JNI_FALSE;
    AAudioStreamBuilder *builder = NULL;
    AAudioStream *stream = NULL;
    _Atomic int32_t sent = 0;
    const int16_t silence[CHANNELS * CHUNK] = {0};
    const char *step = "createStreamBuilder";
    aaudio_result_t error = AAudio_createStreamBuilder(&builder);
    if (error != AAUDIO_OK || !builder) goto done;
    AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setChannelCount(builder, CHANNELS);
    AAudioStreamBuilder_setSampleRate(builder, RATE);
    AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setSharingMode(builder, AAUDIO_SHARING_MODE_SHARED);
    AAudioStreamBuilder_setPerformanceMode(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    if (callback) AAudioStreamBuilder_setDataCallback(builder, fill, &sent);
    step = "openStream";
    error = AAudioStreamBuilder_openStream(builder, &stream);
    if (error != AAUDIO_OK || !stream) goto done;
    step = "output format";
    if (AAudioStream_getChannelCount(stream) != CHANNELS || AAudioStream_getSampleRate(stream) != RATE
            || AAudioStream_getFormat(stream) != AAUDIO_FORMAT_PCM_I16) goto done;
    field(env, bundle, put, "audio_burst", AAudioStream_getFramesPerBurst(stream));
    field(env, bundle, put, "audio_buffer", AAudioStream_getBufferSizeInFrames(stream));
    field(env, bundle, put, "audio_mode", AAudioStream_getPerformanceMode(stream));
    step = "requestStart";
    error = AAudioStream_requestStart(stream);
    if (error != AAUDIO_OK) goto done;
    const int64_t begin = now_ms();
    while (now_ms() - begin < 4000) {
        if (callback) {
            nanosleep(&(const struct timespec){.tv_nsec = 5000000}, NULL);
        } else {
            const int32_t wrote = AAudioStream_write(stream, silence, CHUNK, 250000000);
            if (wrote < 0) {
                step = "write";
                error = wrote;
                goto done;
            }
            atomic_fetch_add(&sent, wrote);
        }
        if (atomic_load(&sent) >= RATE && AAudioStream_getFramesRead(stream) >= RATE / 2) break;
    }
    const int32_t frames = atomic_load(&sent);
    const int64_t read = AAudioStream_getFramesRead(stream);
    const int64_t written = AAudioStream_getFramesWritten(stream);
    field(env, bundle, put, "audio_elapsed_ms", now_ms() - begin);
    field(env, bundle, put, callback ? "audio_callback_frames" : "audio_write_frames", frames);
    field(env, bundle, put, "audio_frames_read", read);
    field(env, bundle, put, "audio_frames_written", written);
    field(env, bundle, put, "audio_xruns", AAudioStream_getXRunCount(stream));
    step = "requestStop";
    error = AAudioStream_requestStop(stream);
    if (error != AAUDIO_OK) goto done;
    step = "playback cursor";
    if (frames >= RATE && written >= RATE && read >= RATE / 2) step = NULL;

done:
    if (stream) {
        aaudio_result_t closed = AAudioStream_close(stream);
        if (!step && closed != AAUDIO_OK) {
            step = "close";
            error = closed;
        }
    }
    if (builder) AAudioStreamBuilder_delete(builder);
    if (step) {
        char detail[128];
        snprintf(detail, sizeof detail, "%s (AAudio %d)", step, error);
        result_string(env, bundle, put, "audio_error", detail);
    }
    return step ? JNI_FALSE : JNI_TRUE;
}
