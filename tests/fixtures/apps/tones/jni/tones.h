#include <android/log.h>
#include <android_native_app_glue.h>
#include <stdbool.h>
#include <stdint.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Tones", __VA_ARGS__)

// Seconds of a clock that never goes back.
double now(void);
// "ok" when the time since `start` is about what it must be, also on a computer with much other work.
const char* lasted(double start, double seconds);

void play_streams(void);
void play_objects(const char* folder);
void use_files(const char* folder);
