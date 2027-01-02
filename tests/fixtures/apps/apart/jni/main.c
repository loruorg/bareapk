/* Each process has its own copy of this library, and a crash of one leaves the other alone. */

#include <jni.h>
#include <stdlib.h>
#include <unistd.h>

/* The glue for native activities wants it. */
struct android_app;
void android_main(struct android_app* app) {}

static int calls;

JNIEXPORT jint JNICALL Java_com_bareapk_apart_Code_count(JNIEnv* env, jclass class) {
    return ++calls;
}

JNIEXPORT jint JNICALL Java_com_bareapk_apart_Code_number(JNIEnv* env, jclass class) {
    return getpid();
}

JNIEXPORT void JNICALL Java_com_bareapk_apart_Code_rest(JNIEnv* env, jclass class) {
    for (;;) pause();
}

/* It ends the process while other threads are in machine code. */
JNIEXPORT void JNICALL Java_com_bareapk_apart_Code_leave(JNIEnv* env, jclass class) {
    _exit(0);
}

JNIEXPORT void JNICALL Java_com_bareapk_apart_Code_fall(JNIEnv* env, jclass class) {
    abort();
}
