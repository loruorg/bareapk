// The screen as machine code sees it.

#include <android/asset_manager_jni.h>
#include <android/choreographer.h>
#include <android/configuration.h>
#include <android_native_app_glue.h>
#include <dlfcn.h>
#include <jni.h>
#include <stdio.h>
#include <string.h>

static char heard[80];

static void on_rate(int64_t period, void* data) {
    size_t length = strlen(heard);
    snprintf(heard + length, sizeof heard - length, " %.0f", 1e9 / (double)period);
}

JNIEXPORT jstring JNICALL Java_com_bareapk_phone_Phone_rates(JNIEnv* env, jclass class) {
    return (*env)->NewStringUTF(env, heard);
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}

JNIEXPORT jstring JNICALL Java_com_bareapk_phone_Phone_ask(JNIEnv* env, jclass class, jobject assets) {
    AConfiguration* c = AConfiguration_new();
    AConfiguration_fromAssetManager(c, AAssetManager_fromJava(env, assets));
    char text[120];
    snprintf(text, sizeof text, "%dx%d smallest %d density %d orientation %d", AConfiguration_getScreenWidthDp(c),
        AConfiguration_getScreenHeightDp(c), AConfiguration_getSmallestScreenWidthDp(c), AConfiguration_getDensity(c),
        AConfiguration_getOrientation(c));
    AConfiguration_delete(c);
    // The library is built for older versions too, which do not have this function.
    void (*listen)(AChoreographer*, AChoreographer_refreshRateCallback, void*);
    *(void**)&listen = dlsym(RTLD_DEFAULT, "AChoreographer_registerRefreshRateCallback");
    if (listen != NULL) listen(AChoreographer_getInstance(), on_rate, NULL);
    return (*env)->NewStringUTF(env, text);
}
