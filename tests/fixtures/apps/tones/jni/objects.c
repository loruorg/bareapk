// OpenSL ES: a player of buffers, a player of a file, and a recorder.

#include "tones.h"
#include <SLES/OpenSLES.h>
#include <SLES/OpenSLES_Android.h>
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define FRAMES 2205

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;
static int buffers, events;
static int16_t sound[FRAMES];

static void wait_until(int* what, int value) {
    struct timespec end;
    clock_gettime(CLOCK_REALTIME, &end);
    end.tv_sec += 10;
    pthread_mutex_lock(&lock);
    while (*what < value && pthread_cond_timedwait(&changed, &lock, &end) == 0) {}
    pthread_mutex_unlock(&lock);
}

static void count(int* what, int more) {
    pthread_mutex_lock(&lock);
    *what += more;
    pthread_cond_broadcast(&changed);
    pthread_mutex_unlock(&lock);
}

static void on_buffer(SLAndroidSimpleBufferQueueItf queue, void* word) {
    // Three more after the first two.
    if (buffers < 3) (*queue)->Enqueue(queue, sound, sizeof sound);
    count(word, 1);
}

static void on_event(SLPlayItf play, void* word, SLuint32 event) {
    if (event & SL_PLAYEVENT_HEADATEND) count(word, 1);
    if (event & SL_PLAYEVENT_HEADATMARKER) count(word, 100);
}

static SLDataFormat_PCM pcm(SLuint32 rate) {
    SLDataFormat_PCM f = {SL_DATAFORMAT_PCM, 1, rate, SL_PCMSAMPLEFORMAT_FIXED_16, SL_PCMSAMPLEFORMAT_FIXED_16,
        SL_SPEAKER_FRONT_CENTER, SL_BYTEORDER_LITTLEENDIAN};
    return f;
}

static void play_buffers(SLEngineItf engine, SLObjectItf mix) {
    SLDataLocator_AndroidSimpleBufferQueue from = {SL_DATALOCATOR_ANDROIDSIMPLEBUFFERQUEUE, 2};
    SLDataFormat_PCM format = pcm(SL_SAMPLINGRATE_44_1);
    SLDataLocator_OutputMix to = {SL_DATALOCATOR_OUTPUTMIX, mix};
    SLDataSource source = {&from, &format};
    SLDataSink sink = {&to, NULL};
    const SLInterfaceID ids[] = {SL_IID_BUFFERQUEUE, SL_IID_VOLUME, SL_IID_EFFECTSEND, SL_IID_ANDROIDCONFIGURATION};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE, SL_BOOLEAN_TRUE, SL_BOOLEAN_TRUE, SL_BOOLEAN_TRUE};
    SLObjectItf player;
    LOG("player %u", (*engine)->CreateAudioPlayer(engine, &player, &source, &sink, 4, ids, needed));
    SLAndroidConfigurationItf configuration;
    SLint32 stream = SL_ANDROID_STREAM_MEDIA;
    LOG("configuration %u", (*player)->GetInterface(player, SL_IID_ANDROIDCONFIGURATION, &configuration));
    LOG("set %u", (*configuration)->SetConfiguration(configuration, SL_ANDROID_KEY_STREAM_TYPE, &stream, sizeof stream));
    SLPlayItf play;
    LOG("early %u", (*player)->GetInterface(player, SL_IID_PLAY, &play));
    LOG("realize %u", (*player)->Realize(player, SL_BOOLEAN_FALSE));
    SLBufferQueueItf queue;
    SLVolumeItf volume;
    SLSeekItf seek;
    LOG("interfaces %u %u %u no seek %u", (*player)->GetInterface(player, SL_IID_PLAY, &play),
        (*player)->GetInterface(player, SL_IID_BUFFERQUEUE, &queue), (*player)->GetInterface(player, SL_IID_VOLUME, &volume),
        (*player)->GetInterface(player, SL_IID_SEEK, &seek));
    SLmillibel level = 1;
    (*volume)->SetVolumeLevel(volume, -600);
    (*volume)->GetVolumeLevel(volume, &level);
    LOG("volume %d too loud %u", level, (*volume)->SetVolumeLevel(volume, 100));
    (*queue)->RegisterCallback(queue, (slBufferQueueCallback)on_buffer, &buffers);
    (*play)->RegisterCallback(play, on_event, &events);
    (*play)->SetCallbackEventsMask(play, SL_PLAYEVENT_HEADATEND);
    SLresult first = (*queue)->Enqueue(queue, sound, sizeof sound), second = (*queue)->Enqueue(queue, sound, sizeof sound);
    LOG("enqueue %u %u full %u", first, second, (*queue)->Enqueue(queue, sound, sizeof sound));
    double start = now();
    LOG("play %u", (*play)->SetPlayState(play, SL_PLAYSTATE_PLAYING));
    wait_until(&events, 1);
    SLBufferQueueState state;
    (*queue)->GetState(queue, &state);
    LOG("buffers %d left %u index %u %s", buffers, state.count, state.playIndex, lasted(start, 0.15));
    (*play)->SetPlayState(play, SL_PLAYSTATE_STOPPED);
    (*queue)->Enqueue(queue, sound, sizeof sound);
    (*queue)->Clear(queue);
    (*queue)->GetState(queue, &state);
    SLmillisecond at = 1, length = 1;
    (*play)->GetPosition(play, &at);
    (*play)->GetDuration(play, &length);
    LOG("cleared %u at %u length %x", state.count, at, length);
    (*player)->Destroy(player);
}

static double given, soonest;

static void note_end(void) {
    double after = now() - given;
    if (after < soonest) soonest = after;
}

static void on_end(SLPlayItf play, void* word, SLuint32 event) {
    note_end();
    count(word, 1);
}

static void on_done(SLAndroidSimpleBufferQueueItf queue, void* word) { note_end(); }

// Game libraries give the next buffer when they hear that there is nothing left, and count it behind the call. So the end must
// not come before that, also when all of a buffer finds room at once.
static void play_one_by_one(SLEngineItf engine, SLObjectItf mix) {
    SLDataLocator_AndroidSimpleBufferQueue from = {SL_DATALOCATOR_ANDROIDSIMPLEBUFFERQUEUE, 2};
    SLDataFormat_PCM format = pcm(SL_SAMPLINGRATE_44_1);
    SLDataLocator_OutputMix to = {SL_DATALOCATOR_OUTPUTMIX, mix};
    SLDataSource source = {&from, &format};
    SLDataSink sink = {&to, NULL};
    const SLInterfaceID ids[] = {SL_IID_BUFFERQUEUE};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE};
    SLObjectItf player;
    SLPlayItf play;
    SLBufferQueueItf queue;
    (*engine)->CreateAudioPlayer(engine, &player, &source, &sink, 1, ids, needed);
    (*player)->Realize(player, SL_BOOLEAN_FALSE);
    (*player)->GetInterface(player, SL_IID_PLAY, &play);
    (*player)->GetInterface(player, SL_IID_BUFFERQUEUE, &queue);
    (*queue)->RegisterCallback(queue, (slBufferQueueCallback)on_done, NULL);
    (*play)->RegisterCallback(play, on_end, &events);
    (*play)->SetCallbackEventsMask(play, SL_PLAYEVENT_HEADATEND);
    events = 0;
    (*play)->SetPlayState(play, SL_PLAYSTATE_PLAYING);
    wait_until(&events, 1);
    soonest = 1;
    for (int i = 0; i < 5; i++) {
        given = now();
        (*queue)->Enqueue(queue, sound, sizeof sound);
        wait_until(&events, i + 2);
    }
    LOG("one by one %d %s", events, soonest < 0.02 ? "too soon" : "ok");
    (*player)->Destroy(player);
}

// Writes half a second of a tone.
static void write_file(const char* path) {
    const uint32_t size = 5 * sizeof sound;
    struct {
        char riff[4]; uint32_t rest; char wave[8]; uint32_t head; uint16_t kind, channels; uint32_t rate, bytes;
        uint16_t frame, bits; char data[4]; uint32_t size;
    } head = {"RIFF", 36 + size, "WAVEfmt ", 16, 1, 1, 22050, 44100, 2, 16, "data", size};
    memcpy(head.wave, "WAVEfmt ", 8);
    memcpy(head.data, "data", 4);
    FILE* f = fopen(path, "wb");
    fwrite(&head, sizeof head, 1, f);
    for (int i = 0; i < 5; i++) fwrite(sound, sizeof sound, 1, f);
    fclose(f);
}

static void play_file(SLEngineItf engine, SLObjectItf mix, const char* folder) {
    char path[512], address[600];
    snprintf(path, sizeof path, "%s/tone.wav", folder);
    snprintf(address, sizeof address, "file://%s", path);
    write_file(path);
    SLDataLocator_URI from = {SL_DATALOCATOR_URI, (SLchar*)address};
    SLDataFormat_MIME format = {SL_DATAFORMAT_MIME, NULL, SL_CONTAINERTYPE_UNSPECIFIED};
    SLDataLocator_OutputMix to = {SL_DATALOCATOR_OUTPUTMIX, mix};
    SLDataSource source = {&from, &format};
    SLDataSink sink = {&to, NULL};
    const SLInterfaceID ids[] = {SL_IID_SEEK, SL_IID_PLAYBACKRATE};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE, SL_BOOLEAN_FALSE};
    SLObjectItf player;
    LOG("file %u", (*engine)->CreateAudioPlayer(engine, &player, &source, &sink, 2, ids, needed));
    LOG("realize %u", (*player)->Realize(player, SL_BOOLEAN_FALSE));
    SLPlayItf play;
    (*player)->GetInterface(player, SL_IID_PLAY, &play);
    events = 0;
    (*play)->RegisterCallback(play, on_event, &events);
    (*play)->SetMarkerPosition(play, 200);
    (*play)->SetCallbackEventsMask(play, SL_PLAYEVENT_HEADATEND | SL_PLAYEVENT_HEADATMARKER);
    double start = now();
    (*play)->SetPlayState(play, SL_PLAYSTATE_PLAYING);
    wait_until(&events, 101);
    SLmillisecond length = 0;
    SLuint32 state = 0;
    (*play)->GetDuration(play, &length);
    (*play)->GetPlayState(play, &state);
    LOG("events %d length %u state %u %s", events, length, state, lasted(start, 0.5));
    (*player)->Destroy(player);
    unlink(path);
}

static void on_record(SLAndroidSimpleBufferQueueItf queue, void* word) {
    count(word, 1);
}

static void record(SLEngineItf engine) {
    SLDataLocator_IODevice from = {SL_DATALOCATOR_IODEVICE, SL_IODEVICE_AUDIOINPUT, SL_DEFAULTDEVICEID_AUDIOINPUT, NULL};
    SLDataLocator_AndroidSimpleBufferQueue to = {SL_DATALOCATOR_ANDROIDSIMPLEBUFFERQUEUE, 2};
    SLDataFormat_PCM format = pcm(SL_SAMPLINGRATE_16);
    SLDataSource source = {&from, NULL};
    SLDataSink sink = {&to, &format};
    const SLInterfaceID ids[] = {SL_IID_ANDROIDSIMPLEBUFFERQUEUE};
    const SLboolean needed[] = {SL_BOOLEAN_TRUE};
    SLObjectItf recorder;
    LOG("recorder %u", (*engine)->CreateAudioRecorder(engine, &recorder, &source, &sink, 1, ids, needed));
    LOG("realize %u", (*recorder)->Realize(recorder, SL_BOOLEAN_FALSE));
    SLRecordItf start_stop;
    SLAndroidSimpleBufferQueueItf queue;
    (*recorder)->GetInterface(recorder, SL_IID_RECORD, &start_stop);
    (*recorder)->GetInterface(recorder, SL_IID_ANDROIDSIMPLEBUFFERQUEUE, &queue);
    void* other = NULL;
    SLresult known = (*recorder)->GetInterface(recorder, SL_IID_BUFFERQUEUE, &other);
    LOG("other name %u same %d", known, other == (void*)queue);
    int16_t heard[2][1600];
    buffers = 0;
    (*queue)->RegisterCallback(queue, on_record, &buffers);
    (*queue)->Enqueue(queue, heard[0], sizeof heard[0]);
    (*queue)->Enqueue(queue, heard[1], sizeof heard[1]);
    double start = now();
    (*start_stop)->SetRecordState(start_stop, SL_RECORDSTATE_RECORDING);
    wait_until(&buffers, 2);
    LOG("recorded %d %s", buffers, lasted(start, 0.2));
    (*start_stop)->SetRecordState(start_stop, SL_RECORDSTATE_STOPPED);
    (*recorder)->Destroy(recorder);
}

void play_objects(const char* folder) {
    for (int i = 0; i < FRAMES; i++) sound[i] = 8000 * sin(i * 440 * 2 * M_PI / 44100);
    SLObjectItf engine_object, mix;
    SLEngineItf engine;
    LOG("engine %u", slCreateEngine(&engine_object, 0, NULL, 0, NULL, NULL));
    LOG("realize %u", (*engine_object)->Realize(engine_object, SL_BOOLEAN_FALSE));
    LOG("interface %u", (*engine_object)->GetInterface(engine_object, SL_IID_ENGINE, &engine));
    const SLInterfaceID ids[] = {SL_IID_ENVIRONMENTALREVERB};
    const SLboolean needed[] = {SL_BOOLEAN_FALSE};
    LOG("mix %u", (*engine)->CreateOutputMix(engine, &mix, 1, ids, needed));
    LOG("realize %u", (*mix)->Realize(mix, SL_BOOLEAN_FALSE));
    play_buffers(engine, mix);
    play_one_by_one(engine, mix);
    play_file(engine, mix, folder);
    record(engine);
    (*mix)->Destroy(mix);
    (*engine_object)->Destroy(engine_object);
}
