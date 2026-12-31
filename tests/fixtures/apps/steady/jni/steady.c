// The tones of machine code: 1200 Hz from a callback of AAudio, 2000 Hz from the buffers of OpenSL ES.

#include <SLES/OpenSLES.h>
#include <SLES/OpenSLES_Android.h>
#include <aaudio/AAudio.h>
#include <jni.h>
#include <math.h>
#include <stdatomic.h>

#define RATE 48000
#define BLOCK 480
#define BUFFERS 4
#define VOLUME 0.18f

static AAudioStream* stream;
static long stream_at;
static atomic_int stream_turns, queue_turns;

static SLObjectItf engine, mix, player;
static int16_t buffers[BUFFERS][2 * BLOCK];
static long queue_at;

static float tone(long at, int hertz) {
    return VOLUME * sinf((float)(at % RATE * hertz % RATE) * 2 * (float)M_PI / RATE);
}

static aaudio_data_callback_result_t give(AAudioStream* s, void* word, void* sound, int32_t frames) {
    float* out = sound;
    for (int i = 0; i < frames; i++, stream_at++) out[2 * i] = out[2 * i + 1] = tone(stream_at, 1200);
    atomic_fetch_add(&stream_turns, 1);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static int start_stream(void) {
    AAudioStreamBuilder* b;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setSampleRate(b, RATE);
    AAudioStreamBuilder_setChannelCount(b, 2);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setDataCallback(b, give, NULL);
    int result = AAudioStreamBuilder_openStream(b, &stream);
    AAudioStreamBuilder_delete(b);
    return result == AAUDIO_OK && AAudioStream_requestStart(stream) == AAUDIO_OK;
}

static void fill(SLAndroidSimpleBufferQueueItf queue, void* word) {
    int16_t* out = buffers[queue_at / BLOCK % BUFFERS];
    for (int i = 0; i < BLOCK; i++, queue_at++) out[2 * i] = out[2 * i + 1] = 32767 * tone(queue_at, 2000);
    (*queue)->Enqueue(queue, out, sizeof buffers[0]);
    atomic_fetch_add(&queue_turns, 1);
}

static int start_queue(void) {
    SLEngineItf make;
    slCreateEngine(&engine, 0, NULL, 0, NULL, NULL);
    (*engine)->Realize(engine, SL_BOOLEAN_FALSE);
    (*engine)->GetInterface(engine, SL_IID_ENGINE, &make);
    (*make)->CreateOutputMix(make, &mix, 0, NULL, NULL);
    (*mix)->Realize(mix, SL_BOOLEAN_FALSE);
    SLDataLocator_AndroidSimpleBufferQueue from = {SL_DATALOCATOR_ANDROIDSIMPLEBUFFERQUEUE, BUFFERS};
    SLDataFormat_PCM format = {SL_DATAFORMAT_PCM, 2, SL_SAMPLINGRATE_48, SL_PCMSAMPLEFORMAT_FIXED_16,
        SL_PCMSAMPLEFORMAT_FIXED_16, SL_SPEAKER_FRONT_LEFT | SL_SPEAKER_FRONT_RIGHT, SL_BYTEORDER_LITTLEENDIAN};
    SLDataLocator_OutputMix to = {SL_DATALOCATOR_OUTPUTMIX, mix};
    SLDataSource source = {&from, &format};
    SLDataSink sink = {&to, NULL};
    const SLInterfaceID ids[] = {SL_IID_BUFFERQUEUE};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE};
    if ((*make)->CreateAudioPlayer(make, &player, &source, &sink, 1, ids, needed) != SL_RESULT_SUCCESS) return 0;
    (*player)->Realize(player, SL_BOOLEAN_FALSE);
    SLPlayItf play;
    SLAndroidSimpleBufferQueueItf queue;
    (*player)->GetInterface(player, SL_IID_PLAY, &play);
    (*player)->GetInterface(player, SL_IID_BUFFERQUEUE, &queue);
    (*queue)->RegisterCallback(queue, fill, NULL);
    for (int i = 0; i < BUFFERS; i++) fill(queue, NULL);
    return (*play)->SetPlayState(play, SL_PLAYSTATE_PLAYING) == SL_RESULT_SUCCESS;
}

JNIEXPORT jboolean JNICALL Java_com_bareapk_steady_Steady_start(JNIEnv* env, jclass type) {
    return start_stream() && start_queue();
}

JNIEXPORT jintArray JNICALL Java_com_bareapk_steady_Steady_stop(JNIEnv* env, jclass type) {
    AAudioStream_requestStop(stream);
    AAudioStream_close(stream);
    (*player)->Destroy(player);
    (*mix)->Destroy(mix);
    (*engine)->Destroy(engine);
    jint made[] = {stream_turns, queue_turns};
    jintArray all = (*env)->NewIntArray(env, 2);
    (*env)->SetIntArrayRegion(env, all, 0, 2, made);
    return all;
}

struct android_app;

// The glue for apps without Java code asks for it.
void android_main(struct android_app* app) {}
