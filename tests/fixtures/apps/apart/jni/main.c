/* Each process has its own copy of this library, and a crash of one leaves the other alone. */

#include <jni.h>
#include <stdlib.h>
#include <unistd.h>

static int calls;

JNIEXPORT jint JNICALL Java_com_bareapk_apart_Code_count(JNIEnv* env, jclass class) {
    return ++calls;
}

JNIEXPORT jint JNICALL Java_com_bareapk_apart_Code_number(JNIEnv* env, jclass class) {
    return getpid();
}

JNIEXPORT void JNICALL Java_com_bareapk_apart_Code_fall(JNIEnv* env, jclass class) {
    abort();
}
