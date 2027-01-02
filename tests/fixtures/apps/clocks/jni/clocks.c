// The clocks as machine code reads them, and waits for a time of day.

#include <android_native_app_glue.h>
#include <errno.h>
#include <jni.h>
#include <poll.h>
#include <pthread.h>
#include <semaphore.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/time.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

// The build of these apps links the glue code of the NDK, which wants it.
void android_main(struct android_app* app) {}

static int64_t millis(struct timespec t) { return (int64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000; }

static int64_t by_library(clockid_t clock) {
    struct timespec t = {0, 0};
    clock_gettime(clock, &t);
    return millis(t);
}

// Without the code of the kernel in the process.
static int64_t by_kernel(clockid_t clock) {
    struct timespec t = {0, 0};
    syscall(__NR_clock_gettime, clock, &t);
    return millis(t);
}

static int64_t by_processor(void) {
#ifdef __aarch64__
    uint64_t count, in_a_second;
    __asm__ volatile("isb; mrs %0, cntvct_el0; mrs %1, cntfrq_el0" : "=r"(count), "=r"(in_a_second));
    return count / in_a_second * 1000 + count % in_a_second * 1000 / in_a_second;
#else
    return by_library(CLOCK_BOOTTIME);
#endif
}

JNIEXPORT jlong JNICALL Java_com_bareapk_clocks_Clocks_read(JNIEnv* env, jclass type, jint which) {
    struct timeval t;
    struct sysinfo info;
    switch (which) {
        case 0: return by_library(CLOCK_REALTIME);
        case 1: return by_library(CLOCK_REALTIME_COARSE);
        case 2: return by_kernel(CLOCK_REALTIME);
        case 3: gettimeofday(&t, NULL); return (int64_t)t.tv_sec * 1000 + t.tv_usec / 1000;
        case 4: return (int64_t)time(NULL) * 1000;
        case 10: return by_library(CLOCK_MONOTONIC);
        case 11: return by_library(CLOCK_MONOTONIC_RAW);
        case 12: return by_library(CLOCK_MONOTONIC_COARSE);
        case 13: return by_kernel(CLOCK_MONOTONIC);
        case 14: return by_library(CLOCK_BOOTTIME);
        case 15: return by_kernel(CLOCK_BOOTTIME);
        case 16: sysinfo(&info); return (int64_t)info.uptime * 1000;
        case 17: return by_processor();
        default: return -1;
    }
}

JNIEXPORT jlong JNICALL Java_com_bareapk_clocks_Clocks_changed(JNIEnv* env, jclass type, jstring path) {
    struct stat s;
    const char* text = (*env)->GetStringUTFChars(env, path, NULL);
    memset(&s, 0, sizeof s);
    stat(text, &s);
    (*env)->ReleaseStringUTFChars(env, path, text);
    return millis(s.st_mtim);
}

// Waits until the clock on the wall shows a time a moment from now.
JNIEXPORT void JNICALL Java_com_bareapk_clocks_Clocks_await(JNIEnv* env, jclass type, jint how, jint moment) {
    struct timespec end;
    clock_gettime(CLOCK_REALTIME, &end);
    end.tv_nsec += moment * 1000000L;
    end.tv_sec += end.tv_nsec / 1000000000;
    end.tv_nsec %= 1000000000;
    if (how == 0) {
        clock_nanosleep(CLOCK_REALTIME, TIMER_ABSTIME, &end, NULL);
    } else if (how == 1) {
        pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
        pthread_cond_t never = PTHREAD_COND_INITIALIZER;
        pthread_mutex_lock(&mutex);
        while (pthread_cond_timedwait(&never, &mutex, &end) != ETIMEDOUT) {
        }
        pthread_mutex_unlock(&mutex);
    } else if (how == 2) {
        sem_t never;
        sem_init(&never, 0, 0);
        while (sem_timedwait(&never, &end) != 0 && errno != ETIMEDOUT) {
        }
    } else {
        struct itimerspec timer = {.it_value = end};
        int file = timerfd_create(CLOCK_REALTIME, 0);
        timerfd_settime(file, TFD_TIMER_ABSTIME, &timer, NULL);
        struct pollfd ready = {.fd = file, .events = POLLIN};
        poll(&ready, 1, 20000);
        close(file);
    }
}
