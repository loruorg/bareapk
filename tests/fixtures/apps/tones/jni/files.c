// The media library: a tone is encoded and written into a file, and then read and decoded in three ways.

#include "tones.h"
#include <fcntl.h>
#include <math.h>
#include <media/NdkImageReader.h>
#include <media/NdkMediaCodec.h>
#include <media/NdkMediaExtractor.h>
#include <media/NdkMediaMuxer.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define RATE 44100
#define FRAMES 22050
#define LAST AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM

static void formats(void) {
    AMediaFormat* f = AMediaFormat_new();
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_WIDTH, 7);
    AMediaFormat_setInt64(f, AMEDIAFORMAT_KEY_DURATION, 1LL << 40);
    AMediaFormat_setFloat(f, AMEDIAFORMAT_KEY_OPERATING_RATE, 1.5f);
    AMediaFormat_setString(f, AMEDIAFORMAT_KEY_MIME, "audio/x");
    AMediaFormat_setBuffer(f, "csd-0", "abc", 3);
    int32_t width = 0;
    int64_t time = 0;
    float rate = 0;
    const char* mime = NULL;
    void* data = NULL;
    size_t size = 0;
    bool all = AMediaFormat_getInt32(f, "width", &width) && AMediaFormat_getInt64(f, "durationUs", &time)
        && AMediaFormat_getFloat(f, "operating-rate", &rate) && AMediaFormat_getString(f, "mime", &mime)
        && AMediaFormat_getBuffer(f, "csd-0", &data, &size);
    LOG("format %d %d %lld %.1f %s %.3s %zu", all, width, (long long)time, rate, mime, (const char*)data, size);
    LOG("other kind %d no value %d", AMediaFormat_getInt64(f, "width", &time), AMediaFormat_getInt32(f, "height", &width));
    AMediaFormat_delete(f);
}

static AMediaFormat* wishes(void) {
    AMediaFormat* f = AMediaFormat_new();
    AMediaFormat_setString(f, AMEDIAFORMAT_KEY_MIME, "audio/mp4a-latm");
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_SAMPLE_RATE, RATE);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_CHANNEL_COUNT, 1);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_BIT_RATE, 96000);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_AAC_PROFILE, 2);
    return f;
}

static void encode(const char* path) {
    AMediaCodec* c = AMediaCodec_createEncoderByType("audio/mp4a-latm");
    AMediaFormat* f = wishes();
    LOG("encoder %d", AMediaCodec_configure(c, f, NULL, NULL, AMEDIACODEC_CONFIGURE_FLAG_ENCODE));
    AMediaFormat_delete(f);
    LOG("start %d", AMediaCodec_start(c));
    int fd = open(path, O_CREAT | O_RDWR | O_TRUNC, 0600);
    AMediaMuxer* muxer = AMediaMuxer_new(fd, AMEDIAMUXER_OUTPUT_FORMAT_MPEG_4);
    ssize_t track = -1;
    int done = 0, failed = 0;
    AMediaCodecBufferInfo info = {0};
    while (!(info.flags & LAST)) {
        ssize_t i = done < FRAMES ? AMediaCodec_dequeueInputBuffer(c, 1000) : -1;
        if (i >= 0) {
            size_t room;
            int16_t* sound = (int16_t*)AMediaCodec_getInputBuffer(c, i, &room);
            int count = FRAMES - done < 2000 ? FRAMES - done : 2000, start = done;
            for (int n = 0; n < count; n++, done++) sound[n] = 9000 * sin(done * 500 * 2 * M_PI / RATE);
            AMediaCodec_queueInputBuffer(c, i, 0, count * 2, start * 1000000LL / RATE, done == FRAMES ? LAST : 0);
        }
        ssize_t o = AMediaCodec_dequeueOutputBuffer(c, &info, 1000);
        if (o == AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED) {
            f = AMediaCodec_getOutputFormat(c);
            track = AMediaMuxer_addTrack(muxer, f);
            AMediaFormat_delete(f);
            AMediaMuxer_start(muxer);
        }
        if (o < 0) {
            info.flags = 0;
            continue;
        }
        if (info.size > 0 && !(info.flags & AMEDIACODEC_BUFFER_FLAG_CODEC_CONFIG)) {
            failed |= AMediaMuxer_writeSampleData(muxer, track, AMediaCodec_getOutputBuffer(c, o, NULL), &info);
        }
        AMediaCodec_releaseOutputBuffer(c, o, false);
    }
    LOG("muxer %d stop %d", failed, AMediaMuxer_stop(muxer));
    AMediaMuxer_delete(muxer);
    close(fd);
    LOG("delete %d", AMediaCodec_delete(c));
}

// What was heard: the number of samples, and how often the wave goes from its low part to its high part.
struct Heard {
    int samples, waves;
    bool low;
};

static void hear(struct Heard* h, const int16_t* sound, int count) {
    for (int i = 0; i < count; i++) {
        // The silence around the tone has some noise.
        if (sound[i] < -2000) h->low = true;
        if (sound[i] > 2000 && h->low) h->waves++, h->low = false;
    }
    h->samples += count;
}

static bool sounds_right(const struct Heard* h) {
    bool right = h->samples >= FRAMES && h->samples <= FRAMES + 4096 && h->waves >= 245 && h->waves <= 255;
    if (!right) LOG("%d samples with %d waves", h->samples, h->waves);
    return right;
}

static AMediaCodec* decoder(AMediaExtractor* e) {
    AMediaFormat* f = AMediaExtractor_getTrackFormat(e, 0);
    const char* mime = "";
    AMediaFormat_getString(f, AMEDIAFORMAT_KEY_MIME, &mime);
    AMediaCodec* c = AMediaCodec_createDecoderByType(mime);
    LOG("decoder for %s %d", mime, AMediaCodec_configure(c, f, NULL, NULL, 0));
    AMediaFormat_delete(f);
    AMediaExtractor_selectTrack(e, 0);
    return c;
}

static void feed(AMediaCodec* c, AMediaExtractor* e, size_t i) {
    size_t room;
    uint8_t* data = AMediaCodec_getInputBuffer(c, i, &room);
    ssize_t size = AMediaExtractor_readSampleData(e, data, room);
    int64_t time = AMediaExtractor_getSampleTime(e);
    AMediaExtractor_advance(e);
    AMediaCodec_queueInputBuffer(c, i, 0, size < 0 ? 0 : size, time < 0 ? 0 : time, size < 0 ? LAST : 0);
}

static void decode(const char* path) {
    AMediaExtractor* e = AMediaExtractor_new();
    int fd = open(path, O_RDONLY);
    LOG("open %d", AMediaExtractor_setDataSourceFd(e, fd, 0, lseek(fd, 0, SEEK_END)));
    close(fd);
    LOG("tracks %zu", AMediaExtractor_getTrackCount(e));
    AMediaCodec* c = decoder(e);
    AMediaCodec_start(c);
    struct Heard heard = {0};
    AMediaCodecBufferInfo info = {0};
    bool fed = false;
    while (!(info.flags & LAST)) {
        ssize_t i = fed ? -1 : AMediaCodec_dequeueInputBuffer(c, 1000);
        if (i >= 0) {
            fed = AMediaExtractor_getSampleTime(e) < 0;
            feed(c, e, i);
        }
        ssize_t o = AMediaCodec_dequeueOutputBuffer(c, &info, 1000);
        if (o < 0) {
            info.flags = 0;
            continue;
        }
        const uint8_t* data = AMediaCodec_getOutputBuffer(c, o, NULL);
        hear(&heard, (const int16_t*)(data + info.offset), info.size / 2);
        AMediaCodec_releaseOutputBuffer(c, o, false);
    }
    LOG("heard %d", sounds_right(&heard));
    AMediaCodec_stop(c);
    AMediaCodec_delete(c);
    AMediaExtractor_delete(e);
}

// The same with functions of the app for the file and for the codec.
struct Work {
    int fd, reads, forms;
    AMediaExtractor* extractor;
    struct Heard heard;
    pthread_mutex_t lock;
    pthread_cond_t changed;
    bool done;
};

static ssize_t read_part(void* word, off64_t at, void* out, size_t count) {
    struct Work* w = word;
    w->reads++;
    ssize_t n = pread64(w->fd, out, count, at);
    return n == 0 && count > 0 ? -1 : n;
}

static ssize_t whole_size(void* word) {
    return lseek(((struct Work*)word)->fd, 0, SEEK_END);
}

static void on_input(AMediaCodec* c, void* word, int32_t i) {
    feed(c, ((struct Work*)word)->extractor, i);
}

static void on_output(AMediaCodec* c, void* word, int32_t i, AMediaCodecBufferInfo* info) {
    struct Work* w = word;
    hear(&w->heard, (const int16_t*)AMediaCodec_getOutputBuffer(c, i, NULL), info->size / 2);
    AMediaCodec_releaseOutputBuffer(c, i, false);
    if (info->flags & LAST) {
        pthread_mutex_lock(&w->lock);
        w->done = true;
        pthread_cond_signal(&w->changed);
        pthread_mutex_unlock(&w->lock);
    }
}

static void on_format(AMediaCodec* c, void* word, AMediaFormat* f) {
    int32_t rate = 0;
    ((struct Work*)word)->forms += AMediaFormat_getInt32(f, AMEDIAFORMAT_KEY_SAMPLE_RATE, &rate) && rate == RATE;
}

static void on_error(AMediaCodec* c, void* word, media_status_t error, int32_t action, const char* detail) {
    LOG("error %d %s", error, detail);
}

static void call(const char* path) {
    struct Work w = {.lock = PTHREAD_MUTEX_INITIALIZER, .changed = PTHREAD_COND_INITIALIZER};
    w.fd = open(path, O_RDONLY);
    AMediaDataSource* source = AMediaDataSource_new();
    AMediaDataSource_setUserdata(source, &w);
    AMediaDataSource_setReadAt(source, read_part);
    AMediaDataSource_setGetSize(source, whole_size);
    w.extractor = AMediaExtractor_new();
    LOG("own source %d", AMediaExtractor_setDataSourceCustom(w.extractor, source));
    AMediaCodec* c = decoder(w.extractor);
    AMediaCodecOnAsyncNotifyCallback functions = {on_input, on_output, on_format, on_error};
    LOG("callback %d", AMediaCodec_setAsyncNotifyCallback(c, functions, &w));
    AMediaCodec_start(c);
    struct timespec end;
    clock_gettime(CLOCK_REALTIME, &end);
    end.tv_sec += 10;
    pthread_mutex_lock(&w.lock);
    while (!w.done && pthread_cond_timedwait(&w.changed, &w.lock, &end) == 0) {}
    pthread_mutex_unlock(&w.lock);
    AMediaCodec_stop(c);
    AMediaCodec_delete(c);
    LOG("heard %d form %d read %d", sounds_right(&w.heard), w.forms > 0, w.reads > 0);
    AMediaExtractor_delete(w.extractor);
    AMediaDataSource_delete(source);
    close(w.fd);
}

static void on_image(void* word, AImageReader* reader) {
    struct Work* w = word;
    pthread_mutex_lock(&w->lock);
    w->done = true;
    pthread_cond_signal(&w->changed);
    pthread_mutex_unlock(&w->lock);
}

// Draws on the surface of a reader, and reads the picture back.
static void images(void) {
    struct Work w = {.lock = PTHREAD_MUTEX_INITIALIZER, .changed = PTHREAD_COND_INITIALIZER};
    AImageReader* reader;
    ANativeWindow* window;
    AImage* image = NULL;
    LOG("reader %d", AImageReader_new(20, 10, AIMAGE_FORMAT_RGBA_8888, 1, &reader));
    LOG("window %d nothing %d", AImageReader_getWindow(reader, &window), AImageReader_acquireNextImage(reader, &image));
    AImageReader_ImageListener listener = {&w, on_image};
    AImageReader_setImageListener(reader, &listener);
    ANativeWindow_setBuffersGeometry(window, 0, 0, WINDOW_FORMAT_RGBA_8888);
    ANativeWindow_Buffer b;
    ANativeWindow_lock(window, &b, NULL);
    ((uint32_t*)b.bits)[3 * b.stride + 5] = 0xff112233;
    ANativeWindow_unlockAndPost(window);
    struct timespec end;
    clock_gettime(CLOCK_REALTIME, &end);
    end.tv_sec += 10;
    pthread_mutex_lock(&w.lock);
    while (!w.done && pthread_cond_timedwait(&w.changed, &w.lock, &end) == 0) {}
    pthread_mutex_unlock(&w.lock);
    LOG("image %d after a call %d", AImageReader_acquireLatestImage(reader, &image), w.done);
    int32_t width, height, planes, row, pixel, size;
    uint8_t* data;
    AImage_getWidth(image, &width);
    AImage_getHeight(image, &height);
    AImage_getNumberOfPlanes(image, &planes);
    AImage_getPlaneRowStride(image, 0, &row);
    AImage_getPlanePixelStride(image, 0, &pixel);
    AImage_getPlaneData(image, 0, &data, &size);
    LOG("%dx%d planes %d color %08x size %d", width, height, planes, *(uint32_t*)(data + 3 * row + 5 * pixel),
        size >= height * width * 4);
    AImage_delete(image);
    AImageReader_delete(reader);
}

void use_files(const char* folder) {
    char path[512];
    snprintf(path, sizeof path, "%s/tone.m4a", folder);
    formats();
    encode(path);
    decode(path);
    call(path);
    unlink(path);
    images();
}
