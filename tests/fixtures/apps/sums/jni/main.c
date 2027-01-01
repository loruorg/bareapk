// Machine code that only computes.

#include <android_native_app_glue.h>
#include <jni.h>

JNIEXPORT jint JNICALL Java_com_bareapk_sums_Sums_add(JNIEnv* env, jclass class, jint a, jint b) {
    return a + b;
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}
