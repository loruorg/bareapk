// The same sensors, for machine code.

#include <android/looper.h>
#include <android/sensor.h>
#include <android_native_app_glue.h>
#include <jni.h>
#include <stdio.h>

enum { IDENT = 3 };

JNIEXPORT jstring JNICALL Java_com_bareapk_senses_Senses_ask(JNIEnv* env, jclass class) {
    ALooper* looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
    ASensorManager* manager = ASensorManager_getInstanceForPackage("com.bareapk.senses");
    ASensorList list;
    int count = ASensorManager_getSensorList(manager, &list);
    const ASensor* compass = ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_MAGNETIC_FIELD);
    const ASensor* light = ASensorManager_getDefaultSensor(manager, ASENSOR_TYPE_LIGHT);
    ASensorEventQueue* queue = ASensorManager_createEventQueue(manager, looper, IDENT, NULL, NULL);
    ASensorEventQueue_enableSensor(queue, compass);
    ALooper_pollOnce(9000, NULL, NULL, NULL);
    ASensorEvent event = {0};
    ASensorEventQueue_getEvents(queue, &event, 1);
    ASensorManager_destroyEventQueue(manager, queue);
    char text[256];
    snprintf(text, sizeof text, "machine code: %d, %s by %s, mode %d, feels %.0f %.0f %.0f, light %s mode %d, last wakes %d", count,
        ASensor_getName(compass), ASensor_getVendor(compass), ASensor_getReportingMode(compass), event.magnetic.x, event.magnetic.y,
        event.magnetic.z, ASensor_getName(light), ASensor_getReportingMode(light), ASensor_isWakeUpSensor(list[count - 1]));
    return (*env)->NewStringUTF(env, text);
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}
