// The tones of machine code: 1200 Hz from a callback of AAudio, 3600 Hz from a thread that writes to AAudio, and 2000 Hz from the
// buffers of OpenSL ES. When the app shall be late, it has only two of these buffers, as some game libraries do, and each block of
// sound comes up to 25 ms after the call for it. The callbacks can also ask Java code for their sound.

#include <SLES/OpenSLES.h>
#include <SLES/OpenSLES_Android.h>
#include <aaudio/AAudio.h>
#include <jni.h>
#include <math.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <unistd.h>

#define MOST 1024
#define BUFFERS 4
#define VOLUME 0.18f

// Frames in a second, those that the app makes at once, and whether it is late with them.
static int rate = 48000, block = 480, is_late;
static atomic_int is_over;

static AAudioStream *stream, *written;
static pthread_t writer;
static long stream_at, written_at;
static atomic_int stream_turns, written_turns, queue_turns;

static SLObjectItf engine, mix, player;
static SLAndroidSimpleBufferQueueItf buffer_queue;
static int16_t buffers[BUFFERS][2 * MOST];
static int buffer_count = BUFFERS, next_buffer;
static long queue_at;
static sem_t empty;
static pthread_t filler;

static JavaVM* vm;
static jclass maker;
static jmethodID make_sound;
static pthread_key_t attached;

static void detach(void* word) {
    (*vm)->DetachCurrentThread(vm);
}

// The next frames of a tone from Java code, which makes an array for them. The thread belongs to the system.
static void ask_java(int16_t* out, int frames, long at, int hertz) {
    JNIEnv* env;
    if ((*vm)->GetEnv(vm, (void**)&env, JNI_VERSION_1_6) != JNI_OK) {
        if ((*vm)->AttachCurrentThread(vm, &env, NULL) != JNI_OK) return;
        pthread_setspecific(attached, env);
    }
    jshortArray made = (*env)->CallStaticObjectMethod(env, maker, make_sound, frames, (jlong)at, hertz);
    (*env)->GetShortArrayRegion(env, made, 0, frames, out);
    (*env)->DeleteLocalRef(env, made);
}

// Some blocks come late, but the app makes its sound faster than it plays.
static void wait_a_little(unsigned* seed) {
    int busy = block * 1000000LL / rate * 2 / 5;
    if (is_late && rand_r(seed) % 12500 < busy) usleep(rand_r(seed) % 25000);
}

static float tone(long at, int hertz) {
    return VOLUME * sinf((float)(at % rate * hertz % rate) * 2 * (float)M_PI / rate);
}

static aaudio_data_callback_result_t give(AAudioStream* s, void* word, void* sound, int32_t frames) {
    static unsigned seed = 1;
    wait_a_little(&seed);
    float* out = sound;
    static int16_t made[MOST];
    for (int from = 0; maker != NULL && from < frames; from += MOST) {
        int count = frames - from < MOST ? frames - from : MOST;
        ask_java(made, count, stream_at, 1200);
        for (int i = from; i < from + count; i++, stream_at++) out[2 * i] = out[2 * i + 1] = made[i - from] / 32768.0f;
    }
    for (int i = 0; maker == NULL && i < frames; i++, stream_at++) out[2 * i] = out[2 * i + 1] = tone(stream_at, 1200);
    atomic_fetch_add(&stream_turns, 1);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static int start_stream(void) {
    AAudioStreamBuilder* b;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setSampleRate(b, rate);
    AAudioStreamBuilder_setChannelCount(b, 2);
    if (is_late) {
        AAudioStreamBuilder_setFramesPerDataCallback(b, block);
    } else {
        AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    }
    AAudioStreamBuilder_setDataCallback(b, give, NULL);
    int result = AAudioStreamBuilder_openStream(b, &stream);
    AAudioStreamBuilder_delete(b);
    return result == AAUDIO_OK && AAudioStream_requestStart(stream) == AAUDIO_OK;
}

// The app asks for nothing, so this stream has the buffer that the device gives.
static void* write_blocks(void* word) {
    static float out[2 * MOST];
    unsigned seed = 2;
    while (!is_over) {
        wait_a_little(&seed);
        for (int i = 0; i < block; i++, written_at++) out[2 * i] = out[2 * i + 1] = tone(written_at, 3600);
        // Some game libraries are so impatient, and still count on all of it.
        if (AAudioStream_write(written, out, block, 1000000) != block) break;
        atomic_fetch_add(&written_turns, 1);
    }
    return NULL;
}

static int start_writer(void) {
    AAudioStreamBuilder* b;
    AAudio_createStreamBuilder(&b);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setSampleRate(b, rate);
    AAudioStreamBuilder_setChannelCount(b, 2);
    int result = AAudioStreamBuilder_openStream(b, &written);
    AAudioStreamBuilder_delete(b);
    if (result != AAUDIO_OK || AAudioStream_requestStart(written) != AAUDIO_OK) return 0;
    return pthread_create(&writer, NULL, write_blocks, NULL) == 0;
}

static void fill(SLAndroidSimpleBufferQueueItf queue, void* word) {
    int16_t* out = buffers[next_buffer];
    next_buffer = (next_buffer + 1) % buffer_count;
    static int16_t made[MOST];
    if (maker != NULL) ask_java(made, block, queue_at, 2000);
    for (int i = 0; i < block; i++, queue_at++) out[2 * i] = out[2 * i + 1] = maker != NULL ? made[i] : (int16_t)(32767 * tone(queue_at, 2000));
    (*queue)->Enqueue(queue, out, 2 * block * sizeof(int16_t));
    atomic_fetch_add(&queue_turns, 1);
}

static void tell(SLAndroidSimpleBufferQueueItf queue, void* word) {
    sem_post(&empty);
}

// Fills the buffer that has played, on a thread that is not the one of the call.
static void* fill_all(void* word) {
    unsigned seed = 3;
    while (sem_wait(&empty) == 0 && !is_over) {
        wait_a_little(&seed);
        fill(buffer_queue, NULL);
    }
    return NULL;
}

static int start_queue(void) {
    SLEngineItf make;
    slCreateEngine(&engine, 0, NULL, 0, NULL, NULL);
    (*engine)->Realize(engine, SL_BOOLEAN_FALSE);
    (*engine)->GetInterface(engine, SL_IID_ENGINE, &make);
    (*make)->CreateOutputMix(make, &mix, 0, NULL, NULL);
    (*mix)->Realize(mix, SL_BOOLEAN_FALSE);
    if (is_late) buffer_count = 2;
    SLDataLocator_AndroidSimpleBufferQueue from = {SL_DATALOCATOR_ANDROIDSIMPLEBUFFERQUEUE, buffer_count};
    SLDataFormat_PCM format = {SL_DATAFORMAT_PCM, 2, rate * 1000, SL_PCMSAMPLEFORMAT_FIXED_16,
        SL_PCMSAMPLEFORMAT_FIXED_16, SL_SPEAKER_FRONT_LEFT | SL_SPEAKER_FRONT_RIGHT, SL_BYTEORDER_LITTLEENDIAN};
    SLDataLocator_OutputMix to = {SL_DATALOCATOR_OUTPUTMIX, mix};
    SLDataSource source = {&from, &format};
    SLDataSink sink = {&to, NULL};
    const SLInterfaceID ids[] = {SL_IID_BUFFERQUEUE};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE};
    if ((*make)->CreateAudioPlayer(make, &player, &source, &sink, 1, ids, needed) != SL_RESULT_SUCCESS) return 0;
    (*player)->Realize(player, SL_BOOLEAN_FALSE);
    SLPlayItf play;
    (*player)->GetInterface(player, SL_IID_PLAY, &play);
    (*player)->GetInterface(player, SL_IID_BUFFERQUEUE, &buffer_queue);
    (*buffer_queue)->RegisterCallback(buffer_queue, is_late ? tell : fill, NULL);
    for (int i = 0; i < buffer_count; i++) fill(buffer_queue, NULL);
    sem_init(&empty, 0, 0);
    if (is_late && pthread_create(&filler, NULL, fill_all, NULL) != 0) return 0;
    return (*play)->SetPlayState(play, SL_PLAYSTATE_PLAYING) == SL_RESULT_SUCCESS;
}

JNIEXPORT void JNICALL Java_com_bareapk_steady_Steady_choose(JNIEnv* env, jclass type, jint new_rate, jint new_block) {
    rate = new_rate;
    block = new_block < MOST ? new_block : MOST;
}

JNIEXPORT jboolean JNICALL Java_com_bareapk_steady_Steady_start(JNIEnv* env, jclass type, jint late_block) {
    if (late_block > 0 && late_block <= MOST) {
        block = late_block;
        is_late = 1;
    }
    return start_stream() && start_writer() && start_queue();
}

// The same with callbacks that ask Java code. Another player has the tone of the thread that writes.
JNIEXPORT jboolean JNICALL Java_com_bareapk_steady_Others_startWithJava(JNIEnv* env, jclass type) {
    (*env)->GetJavaVM(env, &vm);
    pthread_key_create(&attached, detach);
    make_sound = (*env)->GetStaticMethodID(env, type, "sound", "(IJI)[S");
    maker = (*env)->NewGlobalRef(env, type);
    return start_stream() && start_queue();
}

JNIEXPORT jintArray JNICALL Java_com_bareapk_steady_Steady_stop(JNIEnv* env, jclass type) {
    is_over = 1;
    pthread_join(writer, NULL);
    AAudioStream_requestStop(written);
    AAudioStream_close(written);
    AAudioStream_requestStop(stream);
    AAudioStream_close(stream);
    if (is_late) {
        sem_post(&empty);
        pthread_join(filler, NULL);
    }
    (*player)->Destroy(player);
    (*mix)->Destroy(mix);
    (*engine)->Destroy(engine);
    jint made[] = {stream_turns, queue_turns, written_turns};
    jintArray all = (*env)->NewIntArray(env, 3);
    (*env)->SetIntArrayRegion(env, all, 0, 3, made);
    return all;
}

struct android_app;

// The glue for apps without Java code asks for it.
void android_main(struct android_app* app) {}
