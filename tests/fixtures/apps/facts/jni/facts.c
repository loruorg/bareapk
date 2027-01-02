// What the kernel and the C library say about the phone.

#define _GNU_SOURCE

#include <android/asset_manager_jni.h>
#include <android/configuration.h>
#include <arpa/inet.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <jni.h>
#include <net/if.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/statfs.h>
#include <sys/sysinfo.h>
#include <sys/time.h>
#include <sys/system_properties.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

#define NATIVE(result, name) JNIEXPORT result JNICALL Java_com_example_facts_Machine_##name

struct android_app;
// The build links the code of a native activity into each library.
void android_main(struct android_app *app) {}

static jstring text(JNIEnv *env, const char *value) {
    return value && *value ? (*env)->NewStringUTF(env, value) : NULL;
}

NATIVE(jstring, property)(JNIEnv *env, jclass class, jstring name) {
    char value[PROP_VALUE_MAX] = "";
    const char *own = (*env)->GetStringUTFChars(env, name, NULL);
    __system_property_get(own, value);
    (*env)->ReleaseStringUTFChars(env, name, own);
    return text(env, value);
}

static void keep(void *to, const char *name, const char *value, uint32_t serial) {
    *(char **)to = strdup(value);
}

NATIVE(jstring, longProperty)(JNIEnv *env, jclass class, jstring name) {
    const char *own = (*env)->GetStringUTFChars(env, name, NULL);
    const prop_info *info = __system_property_find(own);
    (*env)->ReleaseStringUTFChars(env, name, own);
    char *value = NULL;
    if (info) __system_property_read_callback(info, keep, &value);
    jstring out = text(env, value);
    free(value);
    return out;
}

NATIVE(jstring, uname)(JNIEnv *env, jclass class, jint part) {
    struct utsname all;
    if (uname(&all)) return NULL;
    const char *parts[] = {all.sysname, all.nodename, all.release, all.version, all.machine};
    return text(env, parts[part]);
}

NATIVE(jstring, file)(JNIEnv *env, jclass class, jstring path) {
    const char *own = (*env)->GetStringUTFChars(env, path, NULL);
    int fd = open(own, O_RDONLY | O_CLOEXEC);
    (*env)->ReleaseStringUTFChars(env, path, own);
    if (fd < 0) return NULL;
    size_t length = 0, room = 1 << 20;
    char *all = malloc(room);
    for (ssize_t n; length + 1 < room && (n = read(fd, all + length, room - length - 1)) > 0;) length += n;
    close(fd);
    all[length] = 0;
    jstring out = text(env, all);
    free(all);
    return out;
}

NATIVE(jlong, sysconf)(JNIEnv *env, jclass class, jint name) { return sysconf(name); }

NATIVE(jlong, auxiliary)(JNIEnv *env, jclass class, jint type) { return (jlong)getauxval(type); }

NATIVE(jlong, sysinfo)(JNIEnv *env, jclass class, jint part) {
    struct sysinfo all;
    if (sysinfo(&all)) return -1;
    return part == 0 ? (jlong)all.totalram * all.mem_unit : part == 1 ? (jlong)all.freeram * all.mem_unit : all.uptime;
}

NATIVE(jlong, storage)(JNIEnv *env, jclass class, jstring path, jint part) {
    struct statfs all;
    const char *own = (*env)->GetStringUTFChars(env, path, NULL);
    int failed = statfs(own, &all);
    (*env)->ReleaseStringUTFChars(env, path, own);
    if (failed) return -1;
    return (jlong)(part == 0 ? all.f_blocks : all.f_bavail) * all.f_bsize;
}

NATIVE(jlong, clock)(JNIEnv *env, jclass class, jint which) {
    static const clockid_t clocks[] = {CLOCK_REALTIME, CLOCK_BOOTTIME, CLOCK_MONOTONIC};
    struct timeval day;
    struct timespec now;
    if (which == 4) return time(NULL) * 1000LL;
    if (which == 3) return gettimeofday(&day, NULL) ? -1 : day.tv_sec * 1000LL + day.tv_usec / 1000;
    return clock_gettime(clocks[which], &now) ? -1 : now.tv_sec * 1000LL + now.tv_nsec / 1000000;
}

NATIVE(jint, affinity)(JNIEnv *env, jclass class) {
    cpu_set_t all;
    CPU_ZERO(&all);
    return sched_getaffinity(0, sizeof all, &all) ? -1 : CPU_COUNT(&all);
}

NATIVE(jstring, zone)(JNIEnv *env, jclass class) {
    time_t now = time(NULL);
    struct tm local;
    localtime_r(&now, &local);
    char out[32];
    snprintf(out, sizeof out, "%ld", local.tm_gmtoff);
    return text(env, out);
}

NATIVE(jstring, addresses)(JNIEnv *env, jclass class) {
    struct ifaddrs *all = NULL;
    char out[4096] = "";
    if (getifaddrs(&all)) return NULL;
    for (struct ifaddrs *one = all; one; one = one->ifa_next) {
        if (!one->ifa_addr || one->ifa_addr->sa_family != AF_INET || one->ifa_flags & IFF_LOOPBACK) continue;
        char address[INET_ADDRSTRLEN];
        inet_ntop(AF_INET, &((struct sockaddr_in *)one->ifa_addr)->sin_addr, address, sizeof address);
        uint32_t mask = one->ifa_netmask ? ((struct sockaddr_in *)one->ifa_netmask)->sin_addr.s_addr : 0;
        size_t at = strlen(out);
        snprintf(out + at, sizeof out - at, "%s %s/%d\n", one->ifa_name, address, __builtin_popcount(mask));
    }
    freeifaddrs(all);
    return text(env, out);
}

NATIVE(jstring, configuration)(JNIEnv *env, jclass class, jobject assets, jint part) {
    AConfiguration *own = AConfiguration_new();
    AConfiguration_fromAssetManager(own, AAssetManager_fromJava(env, assets));
    char out[32] = "", language[2] = "", country[2] = "";
    switch (part) {
    case 0: snprintf(out, sizeof out, "%d", AConfiguration_getDensity(own)); break;
    case 1: snprintf(out, sizeof out, "%d", AConfiguration_getScreenWidthDp(own)); break;
    case 2: snprintf(out, sizeof out, "%d", AConfiguration_getScreenHeightDp(own)); break;
    case 3: snprintf(out, sizeof out, "%d", AConfiguration_getMcc(own)); break;
    case 4: snprintf(out, sizeof out, "%d", AConfiguration_getMnc(own)); break;
    default:
        AConfiguration_getLanguage(own, language);
        AConfiguration_getCountry(own, country);
        snprintf(out, sizeof out, "%.2s-%.2s", language, country);
    }
    AConfiguration_delete(own);
    return text(env, out);
}
