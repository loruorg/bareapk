// AAudio: a stream that the app fills, one that asks the app for sound, and one from the microphone.

#include "tones.h"
#include <aaudio/AAudio.h>
#include <math.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>

#define SECOND 1000000000LL

static const char* state(AAudioStream* s) {
    return AAudio_convertStreamStateToText(AAudioStream_getState(s));
}

static void write_stream(void) {
    AAudioStreamBuilder* b;
    AAudioStream* s;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setFormat(b, 77);
    LOG("bad format %s", AAudio_convertResultToText(AAudioStreamBuilder_openStream(b, &s)));
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setSampleRate(b, 44100);
    AAudioStreamBuilder_setChannelCount(b, 1);
    AAudioStreamBuilder_setUsage(b, AAUDIO_USAGE_GAME);
    LOG("open %s", AAudio_convertResultToText(AAudioStreamBuilder_openStream(b, &s)));
    LOG("delete %d", AAudioStreamBuilder_delete(b));
    LOG("rate %d channels %d format %d direction %d usage %d", AAudioStream_getSampleRate(s),
        AAudioStream_getChannelCount(s), AAudioStream_getFormat(s), AAudioStream_getDirection(s),
        AAudioStream_getUsage(s));
    int burst = AAudioStream_getFramesPerBurst(s), size = AAudioStream_getBufferSizeInFrames(s);
    LOG("%s burst %d size %d", state(s), burst > 0, size >= burst && size <= AAudioStream_getBufferCapacityInFrames(s));
    int16_t* sound = malloc(44100 * 2);
    for (int i = 0; i < 44100; i++) sound[i] = 8000 * sin(i * 440 * 2 * M_PI / 44100);
    double start = now();
    LOG("start %d", AAudioStream_requestStart(s));
    LOG("start again %s", AAudio_convertResultToText(AAudioStream_requestStart(s)));
    LOG("wrote %d %s", AAudioStream_write(s, sound, 44100, 10 * SECOND), lasted(start, 1.0 - (double)size / 44100));
    int64_t position = 0, time = 0;
    int stamped = AAudioStream_getTimestamp(s, CLOCK_MONOTONIC, &position, &time);
    LOG("stamp %d %d %d", stamped, position > 20000 && position <= 44100, llabs(time - (int64_t)(now() * 1e9)) < SECOND);
    aaudio_stream_state_t next = AAUDIO_STREAM_STATE_STARTED;
    LOG("no change %s", AAudio_convertResultToText(
        AAudioStream_waitForStateChange(s, AAUDIO_STREAM_STATE_STARTED, &next, SECOND / 100)));
    AAudioStream_requestPause(s);
    while (AAudioStream_getState(s) == AAUDIO_STREAM_STATE_PAUSING) AAudioStream_waitForStateChange(s, AAUDIO_STREAM_STATE_PAUSING, &next, SECOND);
    LOG("%s %d", state(s), AAudioStream_getFramesRead(s) <= AAudioStream_getFramesWritten(s));
    LOG("flush %d", AAudioStream_requestFlush(s));
    AAudioStream_requestStart(s);
    LOG("again %d", AAudioStream_write(s, sound, 4410, 10 * SECOND));
    LOG("short patience %d", AAudioStream_write(s, sound, 8820, SECOND / 1000));
    int some = AAudioStream_write(s, sound, 8820, 0);
    LOG("no patience %d", some >= 0 && some < 8820);
    LOG("stop %d", AAudioStream_requestStop(s));
    while (AAudioStream_getState(s) == AAUDIO_STREAM_STATE_STOPPING) AAudioStream_waitForStateChange(s, AAUDIO_STREAM_STATE_STOPPING, &next, SECOND);
    LOG("%s wrote %lld", state(s), (long long)AAudioStream_getFramesWritten(s) - some);
    LOG("close %d", AAudioStream_close(s));
    free(sound);
}

struct Tone {
    pthread_t maker;
    int frames, turns, other_thread;
    float phase;
};

static aaudio_data_callback_result_t give(AAudioStream* s, void* word, void* sound, int32_t frames) {
    struct Tone* t = word;
    float* out = sound;
    for (int i = 0; i < frames; i++, t->phase += 0.05f) out[2 * i] = out[2 * i + 1] = 0.2f * sinf(t->phase);
    t->frames += frames;
    t->turns++;
    t->other_thread = !pthread_equal(t->maker, pthread_self());
    return t->frames < 24000 ? AAUDIO_CALLBACK_RESULT_CONTINUE : AAUDIO_CALLBACK_RESULT_STOP;
}

static void ask_stream(void) {
    struct Tone tone = {.maker = pthread_self()};
    AAudioStreamBuilder* b;
    AAudioStream* s;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setSampleRate(b, 48000);
    AAudioStreamBuilder_setChannelCount(b, 2);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setFramesPerDataCallback(b, 480);
    AAudioStreamBuilder_setDataCallback(b, give, &tone);
    AAudioStreamBuilder_openStream(b, &s);
    AAudioStreamBuilder_delete(b);
    LOG("turn of %d", AAudioStream_getFramesPerDataCallback(s));
    double start = now();
    AAudioStream_requestStart(s);
    aaudio_stream_state_t next;
    for (int i = 100; i > 0 && AAudioStream_getState(s) != AAUDIO_STREAM_STATE_STOPPED; i--) {
        AAudioStream_waitForStateChange(s, AAudioStream_getState(s), &next, SECOND / 10);
    }
    LOG("gave %d in %d turns, other thread %d, %s", tone.frames, tone.turns, tone.other_thread, state(s));
    LOG("time %s", lasted(start, 0.4));
    LOG("close %d", AAudioStream_close(s));
}

static void read_stream(void) {
    AAudioStreamBuilder* b;
    AAudioStream* s;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setDirection(b, AAUDIO_DIRECTION_INPUT);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setSampleRate(b, 16000);
    AAudioStreamBuilder_setChannelCount(b, 1);
    LOG("microphone %s", AAudio_convertResultToText(AAudioStreamBuilder_openStream(b, &s)));
    AAudioStreamBuilder_delete(b);
    int16_t sound[3200];
    double start = now();
    AAudioStream_requestStart(s);
    LOG("read %d %s", AAudioStream_read(s, sound, 3200, SECOND / 1000), lasted(start, 0.2));
    LOG("pause %s", AAudio_convertResultToText(AAudioStream_requestPause(s)));
    LOG("stop %d", AAudioStream_requestStop(s));
    LOG("close %d", AAudioStream_close(s));
}

void play_streams(void) {
    write_stream();
    ask_stream();
    read_stream();
}
