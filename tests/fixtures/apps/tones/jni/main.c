// Sound and media files from machine code: AAudio, OpenSL ES and the media library.

#include "tones.h"
#include <time.h>

double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

const char* lasted(double start, double seconds) {
    double all = now() - start;
    if (all < seconds * 0.6) return "too fast";
    return all < seconds + 5 ? "ok" : "too slow";
}

void android_main(struct android_app* app) {
    play_streams();
    play_objects(app->activity->internalDataPath);
    use_files(app->activity->internalDataPath);
    LOG("end");
    ANativeActivity_finish(app->activity);
    while (!app->destroyRequested) {
        struct android_poll_source* source = NULL;
        if (ALooper_pollOnce(-1, NULL, NULL, (void**)&source) >= 0 && source != NULL) source->process(app, source);
    }
}
