// The sound of the phone as machine code sees it: a stream that the app fills when it is asked, until its loudspeaker is gone.

#include <aaudio/AAudio.h>
#include <android_native_app_glue.h>
#include <jni.h>
#include <media/NdkMediaCodec.h>
#include <math.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

static AAudioStream* stream;
static atomic_int lost, losses, asked;
static float phase;

static aaudio_data_callback_result_t give(AAudioStream* s, void* word, void* sound, int32_t frames) {
    float* out = sound;
    for (int i = 0; i < frames; i++, phase += 0.05f) out[i] = 0.1f * sinf(phase);
    atomic_fetch_add(&asked, frames);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static void on_error(AAudioStream* s, void* word, aaudio_result_t error) {
    atomic_store(&lost, word == &lost && s == stream ? error : 1);
    atomic_fetch_add(&losses, 1);
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}

/** The error that the stream has heard of, or 0. */
JNIEXPORT jint JNICALL Java_com_bareapk_earshot_Earshot_lost(JNIEnv* env, jclass class) {
    return atomic_load(&lost);
}

/** How often a stream has lost its loudspeaker. */
JNIEXPORT jint JNICALL Java_com_bareapk_earshot_Earshot_losses(JNIEnv* env, jclass class) {
    return atomic_load(&losses);
}

/** Opens a stream that leaves all choices to the device, and gives the number of its loudspeaker. */
JNIEXPORT jint JNICALL Java_com_bareapk_earshot_Earshot_open(JNIEnv* env, jclass class, jintArray numbers) {
    AAudioStreamBuilder* b;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setChannelCount(b, 1);
    AAudioStreamBuilder_setDataCallback(b, give, NULL);
    AAudioStreamBuilder_setErrorCallback(b, on_error, &lost);
    atomic_store(&lost, 0);
    atomic_store(&asked, 0);
    AAudioStreamBuilder_openStream(b, &stream);
    AAudioStreamBuilder_delete(b);
    AAudioStream_requestStart(stream);
    jint all[] = {AAudioStream_getSampleRate(stream), AAudioStream_getFramesPerBurst(stream),
        // The app cannot make it so short that the sound breaks off.
        AAudioStream_setBufferSizeInFrames(stream, 2 * AAudioStream_getFramesPerBurst(stream)) >= 2 * AAudioStream_getFramesPerBurst(stream)};
    (*env)->SetIntArrayRegion(env, numbers, 0, 3, all);
    return AAudioStream_getDeviceId(stream);
}

/** Closes the stream. Says what it was when the loudspeaker had gone. */
JNIEXPORT jstring JNICALL Java_com_bareapk_earshot_Earshot_close(JNIEnv* env, jclass class) {
    char text[120];
    float one = 0;
    snprintf(text, sizeof text, "%s, start %s, write %s", AAudio_convertStreamStateToText(AAudioStream_getState(stream)),
        AAudio_convertResultToText(AAudioStream_requestStart(stream)),
        AAudio_convertResultToText(AAudioStream_write(stream, &one, 1, 0)));
    AAudioStream_close(stream);
    return (*env)->NewStringUTF(env, text);
}

/** Frames that the stream has asked for. */
JNIEXPORT jint JNICALL Java_com_bareapk_earshot_Earshot_asked(JNIEnv* env, jclass class) {
    return atomic_load(&asked);
}

/** The names that machine code gets for a type and for a name. */
JNIEXPORT jstring JNICALL Java_com_bareapk_earshot_Earshot_codecs(JNIEnv* env, jclass class) {
    char text[200], *name;
    AMediaCodec* first = AMediaCodec_createDecoderByType("video/avc");
    AMediaCodec_getName(first, &name);
    snprintf(text, sizeof text, "%s", name);
    AMediaCodec_releaseName(first, name);
    AMediaCodec_delete(first);
    AMediaCodec* second = AMediaCodec_createCodecByName("c2.example.avc.encoder");
    AMediaCodec_getName(second, &name);
    snprintf(text + strlen(text), sizeof text - strlen(text), " %s", name);
    AMediaCodec_releaseName(second, name);
    AMediaCodec_delete(second);
    AMediaCodec* none = AMediaCodec_createCodecByName("c2.example.avc.decoder.secure");
    snprintf(text + strlen(text), sizeof text - strlen(text), " %s", none == NULL ? "none" : "one");
    return (*env)->NewStringUTF(env, text);
}
