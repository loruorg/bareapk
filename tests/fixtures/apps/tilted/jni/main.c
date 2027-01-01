// The same sensors, for machine code.

#include <android/looper.h>
#include <android/sensor.h>
#include <android_native_app_glue.h>
#include <jni.h>
#include <stdio.h>
#include <string.h>

enum { IDENT = 3 };

JNIEXPORT jstring JNICALL Java_com_bareapk_tilted_Tilted_ask(JNIEnv* env, jclass class) {
    ALooper* looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
    ASensorManager* manager = ASensorManager_getInstanceForPackage("com.bareapk.tilted");
    ASensorList list;
    int count = ASensorManager_getSensorList(manager, &list);
    const ASensor* sensor = ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_ACCELEROMETER);
    ASensorEventQueue* queue = ASensorManager_createEventQueue(manager, looper, IDENT, NULL, NULL);
    int on = ASensorEventQueue_registerSensor(queue, sensor, 10000, 0);
    int ident = ALooper_pollOnce(9000, NULL, NULL, NULL);
    ASensorEvent event;
    memset(&event, 0, sizeof event);
    int has = ASensorEventQueue_hasEvents(queue);
    int got = (int)ASensorEventQueue_getEvents(queue, &event, 1);
    int off = ASensorEventQueue_disableSensor(queue, sensor);
    int gone = ASensorManager_destroyEventQueue(manager, queue);
    char text[256];
    snprintf(text, sizeof text, "machine code: %d, first %d, %s %s %d, on %d, poll %d, %d %d %d: %.0f %.0f %.0f, off %d %d", count,
             list[0] == sensor, ASensor_getName(sensor), ASensor_getStringType(sensor), ASensor_getMinDelay(sensor), on,
             ident == IDENT, has, got, event.version == sizeof event && event.type == ASENSOR_TYPE_ACCELEROMETER,
             event.acceleration.x, event.acceleration.y, event.acceleration.z, off, gone);
    return (*env)->NewStringUTF(env, text);
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}
