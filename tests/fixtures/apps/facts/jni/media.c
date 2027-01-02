// What the libraries of machine code say about sensors, cameras, codecs and sound.

#include <aaudio/AAudio.h>
#include <android/looper.h>
#include <android/sensor.h>
#include <camera/NdkCameraManager.h>
#include <dlfcn.h>
#include <jni.h>
#include <media/NdkMediaCodec.h>
#include <stdio.h>
#include <string.h>

#define NATIVE(result, name) JNIEXPORT result JNICALL Java_com_example_facts_Machine_##name
#define LOAD(library, name) __typeof__(name) *name##_ = (__typeof__(name) *)dlsym(library, #name)
#define ROOM (64 << 10)
#define OWNER "com.example.facts"

NATIVE(jstring, sensors)(JNIEnv *env, jclass class) {
    static char out[ROOM];
    ASensorList all;
    size_t at = 0;
    int count = ASensorManager_getSensorList(ASensorManager_getInstanceForPackage(OWNER), &all);
    out[0] = 0;
    for (int i = 0; i < count && at < ROOM; i++) {
        at += snprintf(out + at, ROOM - at, "%s\t%s\t%s\t%.9g\t%d\t%s\n", ASensor_getStringType(all[i]), ASensor_getName(all[i]),
                       ASensor_getVendor(all[i]), ASensor_getResolution(all[i]), ASensor_getMinDelay(all[i]),
                       ASensor_isWakeUpSensor(all[i]) ? "true" : "false");
    }
    return (*env)->NewStringUTF(env, out);
}

// The first values of a sensor, with spaces between them. Null when it says nothing for a second.
NATIVE(jstring, sensed)(JNIEnv *env, jclass class, jint type, jint count) {
    ASensorManager *manager = ASensorManager_getInstanceForPackage(OWNER);
    const ASensor *sensor = ASensorManager_getDefaultSensor(manager, type);
    ALooper *looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
    ASensorEventQueue *queue = sensor ? ASensorManager_createEventQueue(manager, looper, 1, NULL, NULL) : NULL;
    if (!queue) return NULL;
    char out[256] = "";
    ASensorEvent event;
    if (ASensorEventQueue_enableSensor(queue, sensor) >= 0) {
        for (int i = 0; i < 20 && !*out; i++) {
            ALooper_pollOnce(50, NULL, NULL, NULL);
            if (ASensorEventQueue_getEvents(queue, &event, 1) < 1 || event.type != type) continue;
            for (size_t n = 0, at = 0; n < (size_t)count && at < sizeof out; n++) {
                at += snprintf(out + at, sizeof out - at, n ? " %.9g" : "%.9g", event.data[n]);
            }
        }
        ASensorEventQueue_disableSensor(queue, sensor);
    }
    ASensorManager_destroyEventQueue(manager, queue);
    return *out ? (*env)->NewStringUTF(env, out) : NULL;
}

NATIVE(jstring, cameras)(JNIEnv *env, jclass class) {
    char out[4096] = "";
    void *library = dlopen("libcamera2ndk.so", RTLD_NOW);
    if (!library) return NULL;
    LOAD(library, ACameraManager_create);
    LOAD(library, ACameraManager_delete);
    LOAD(library, ACameraManager_getCameraIdList);
    LOAD(library, ACameraManager_deleteCameraIdList);
    LOAD(library, ACameraManager_getCameraCharacteristics);
    LOAD(library, ACameraMetadata_getConstEntry);
    LOAD(library, ACameraMetadata_free);
    ACameraManager *manager = ACameraManager_create_();
    ACameraIdList *ids = NULL;
    if (ACameraManager_getCameraIdList_(manager, &ids) != ACAMERA_OK) return NULL;
    for (int i = 0; i < ids->numCameras; i++) {
        ACameraMetadata *one = NULL;
        ACameraMetadata_const_entry facing, turned, size, level;
        if (ACameraManager_getCameraCharacteristics_(manager, ids->cameraIds[i], &one) != ACAMERA_OK) continue;
        if (ACameraMetadata_getConstEntry_(one, ACAMERA_LENS_FACING, &facing) == ACAMERA_OK &&
            ACameraMetadata_getConstEntry_(one, ACAMERA_SENSOR_ORIENTATION, &turned) == ACAMERA_OK &&
            ACameraMetadata_getConstEntry_(one, ACAMERA_SENSOR_INFO_PIXEL_ARRAY_SIZE, &size) == ACAMERA_OK &&
            ACameraMetadata_getConstEntry_(one, ACAMERA_INFO_SUPPORTED_HARDWARE_LEVEL, &level) == ACAMERA_OK) {
            size_t at = strlen(out);
            snprintf(out + at, sizeof out - at, "%d\t%d\t%dx%d\t%d\n", facing.data.u8[0], turned.data.i32[0], size.data.i32[0],
                     size.data.i32[1], level.data.u8[0]);
        }
        ACameraMetadata_free_(one);
    }
    ACameraManager_deleteCameraIdList_(ids);
    ACameraManager_delete_(manager);
    return (*env)->NewStringUTF(env, out);
}

NATIVE(jstring, codec)(JNIEnv *env, jclass class, jstring type, jboolean isEncoder) {
    const char *own = (*env)->GetStringUTFChars(env, type, NULL);
    AMediaCodec *codec = isEncoder ? AMediaCodec_createEncoderByType(own) : AMediaCodec_createDecoderByType(own);
    (*env)->ReleaseStringUTFChars(env, type, own);
    char *name = NULL;
    jstring out = NULL;
    if (codec && AMediaCodec_getName(codec, &name) == AMEDIA_OK) {
        out = (*env)->NewStringUTF(env, name);
        AMediaCodec_releaseName(codec, name);
    }
    if (codec) AMediaCodec_delete(codec);
    return out;
}

// What a stream gets that asks for nothing: 0 is the rate, 1 the frames of each step.
NATIVE(jint, stream)(JNIEnv *env, jclass class, jint part) {
    AAudioStreamBuilder *builder = NULL;
    AAudioStream *stream = NULL;
    int out = -1;
    if (AAudio_createStreamBuilder(&builder) != AAUDIO_OK) return out;
    AAudioStreamBuilder_setPerformanceMode(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    if (AAudioStreamBuilder_openStream(builder, &stream) == AAUDIO_OK) {
        out = part == 0 ? AAudioStream_getSampleRate(stream) : AAudioStream_getFramesPerBurst(stream);
        AAudioStream_close(stream);
    }
    AAudioStreamBuilder_delete(builder);
    return out;
}
