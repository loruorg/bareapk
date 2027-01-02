// The first camera of the phone, for machine code: one photo, then a preview.

#include <android_native_app_glue.h>
#include <camera/NdkCameraCaptureSession.h>
#include <camera/NdkCameraDevice.h>
#include <camera/NdkCameraManager.h>
#include <camera/NdkCameraMetadata.h>
#include <camera/NdkCaptureRequest.h>
#include <jni.h>
#include <media/NdkImageReader.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

/// What the functions of the camera have heard, in their order.
static char heard[256];
static int free_cameras, previews;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;

static void hear(const char* text) {
    pthread_mutex_lock(&lock);
    strncat(heard, text, sizeof heard - strlen(heard) - 1);
    pthread_cond_broadcast(&changed);
    pthread_mutex_unlock(&lock);
}

/// Waits until it has heard something at its end, or has seen so many pictures of the preview.
static int waits_for(const char* end, int pictures) {
    struct timespec limit;
    clock_gettime(CLOCK_REALTIME, &limit);
    limit.tv_sec += 20;
    pthread_mutex_lock(&lock);
    int late = 0;
    while (!late && (previews < pictures || strlen(heard) < strlen(end) || strcmp(heard + strlen(heard) - strlen(end), end) != 0)) {
        late = pthread_cond_timedwait(&changed, &lock, &limit);
    }
    pthread_mutex_unlock(&lock);
    return !late;
}

static void camera_is_free(void* word, const char* id) {
    pthread_mutex_lock(&lock);
    free_cameras++;
    pthread_cond_broadcast(&changed);
    pthread_mutex_unlock(&lock);
}
static void camera_is_used(void* word, const char* id) {}
static void disconnected(void* word, ACameraDevice* device) { hear(" gone"); }
static void failed(void* word, ACameraDevice* device, int error) { hear(" error"); }
static void closed(void* word, ACameraCaptureSession* session) { hear(" closed"); }
static void ready(void* word, ACameraCaptureSession* session) { hear(" ready"); }
static void active(void* word, ACameraCaptureSession* session) { hear(" active"); }

static void started(void* word, ACameraCaptureSession* session, const ACaptureRequest* request, int64_t time) {
    hear(time > 0 && word == heard ? " began" : " wrong");
}

static void completed(void* word, ACameraCaptureSession* session, ACaptureRequest* request, const ACameraMetadata* result) {
    void* own = NULL;
    ACaptureRequest_getUserContext(request, &own);
    ACameraMetadata_const_entry turned = {0};
    ACameraMetadata_getConstEntry(result, ACAMERA_JPEG_ORIENTATION, &turned);
    hear(own == &lock && turned.count == 1 && turned.data.i32[0] == 90 ? " done" : " wrong");
}

static void sequence_ended(void* word, ACameraCaptureSession* session, int id, int64_t last) {
    char text[32];
    snprintf(text, sizeof text, " end %d%s", id, id == 0 && last != 0 ? " wrong" : "");
    hear(text);
}

static void previewed(void* word, ACameraCaptureSession* session, ACaptureRequest* request, const ACameraMetadata* result) {
    pthread_mutex_lock(&lock);
    previews++;
    pthread_cond_broadcast(&changed);
    pthread_mutex_unlock(&lock);
}

static ACaptureSessionOutput* output_of(AImageReader* reader, ACaptureSessionOutputContainer* all, ACameraOutputTarget** target) {
    ANativeWindow* window = NULL;
    ACaptureSessionOutput* output = NULL;
    AImageReader_getWindow(reader, &window);
    ACaptureSessionOutput_create(window, &output);
    ACaptureSessionOutputContainer_add(all, output);
    ACameraOutputTarget_create(window, target);
    return output;
}

JNIEXPORT jstring JNICALL Java_com_bareapk_lenses_Lenses_shoot(JNIEnv* env, jclass class) {
    ACameraManager* manager = ACameraManager_create();
    ACameraManager_AvailabilityCallbacks news = {NULL, camera_is_free, camera_is_used};
    ACameraManager_registerAvailabilityCallback(manager, &news);
    ACameraIdList* list = NULL;
    ACameraManager_getCameraIdList(manager, &list);
    ACameraMetadata* facts = NULL;
    ACameraMetadata_const_entry facing = {0};
    ACameraManager_getCameraCharacteristics(manager, list->cameraIds[0], &facts);
    ACameraMetadata_getConstEntry(facts, ACAMERA_LENS_FACING, &facing);

    ACameraDevice_StateCallbacks states = {NULL, disconnected, failed};
    ACameraDevice* device = NULL;
    camera_status_t missing = ACameraManager_openCamera(manager, "7", &states, &device);
    camera_status_t opened = ACameraManager_openCamera(manager, list->cameraIds[0], &states, &device);

    AImageReader *files = NULL, *frames = NULL;
    AImageReader_new(640, 480, AIMAGE_FORMAT_JPEG, 2, &files);
    AImageReader_new(320, 240, AIMAGE_FORMAT_YUV_420_888, 3, &frames);
    ACaptureSessionOutputContainer* outputs = NULL;
    ACaptureSessionOutputContainer_create(&outputs);
    ACameraOutputTarget *file = NULL, *frame = NULL;
    ACaptureSessionOutput* first = output_of(files, outputs, &file);
    ACaptureSessionOutput* second = output_of(frames, outputs, &frame);
    ACameraCaptureSession_stateCallbacks turns = {NULL, closed, ready, active};
    ACameraCaptureSession* session = NULL;
    camera_status_t made = ACameraDevice_createCaptureSession(device, outputs, &turns, &session);

    ACaptureRequest* still = NULL;
    ACameraDevice_createCaptureRequest(device, TEMPLATE_STILL_CAPTURE, &still);
    int32_t right = 90;
    uint8_t byte = 1;
    // A value of another type is an error.
    camera_status_t wrong = ACaptureRequest_setEntry_u8(still, ACAMERA_JPEG_ORIENTATION, 1, &byte);
    ACaptureRequest_setEntry_i32(still, ACAMERA_JPEG_ORIENTATION, 1, &right);
    ACaptureRequest_setUserContext(still, &lock);
    ACaptureRequest_addTarget(still, file);
    ACameraCaptureSession_captureCallbacks one = {heard, started, NULL, completed, NULL, sequence_ended, NULL, NULL};
    int number = -1;
    ACameraCaptureSession_capture(session, &one, 1, &still, &number);
    int is_done = waits_for(" ready", 0);
    AImage* image = NULL;
    uint8_t* bytes = NULL;
    int length = 0;
    int32_t width = 0, height = 0;
    AImageReader_acquireNextImage(files, &image);
    AImage_getPlaneData(image, 0, &bytes, &length);
    AImage_getWidth(image, &width);
    AImage_getHeight(image, &height);
    int is_file = bytes != NULL && length > 1000 && bytes[0] == 0xff && bytes[1] == 0xd8;
    AImage_delete(image);

    ACaptureRequest* preview = NULL;
    ACameraDevice_createCaptureRequest(device, TEMPLATE_PREVIEW, &preview);
    ACaptureRequest_addTarget(preview, frame);
    ACameraCaptureSession_captureCallbacks many = {heard, NULL, NULL, previewed, NULL, sequence_ended, NULL, NULL};
    ACameraCaptureSession_setRepeatingRequest(session, &many, 1, &preview, NULL);
    is_done &= waits_for(" active", 3);
    ACameraCaptureSession_stopRepeating(session);
    is_done &= waits_for(" ready", 3);
    ACameraCaptureSession_close(session);
    is_done &= waits_for(" closed", 3);
    camera_status_t shut = ACameraDevice_close(device);

    ACameraManager_unregisterAvailabilityCallback(manager, &news);
    char text[640];
    snprintf(text, sizeof text, "%d camera, facing %d, free %d, status %d %d %d %d %d, photo %dx%d %d number %d, heard%s, in time %d",
        list->numCameras, facing.data.u8[0], free_cameras > 0, missing, opened, made, wrong, shut, width, height, is_file, number, heard,
        is_done);
    ACaptureRequest_free(still);
    ACaptureRequest_free(preview);
    ACameraOutputTarget_free(file);
    ACameraOutputTarget_free(frame);
    ACaptureSessionOutput_free(first);
    ACaptureSessionOutput_free(second);
    ACaptureSessionOutputContainer_free(outputs);
    AImageReader_delete(files);
    AImageReader_delete(frames);
    ACameraMetadata_free(facts);
    ACameraManager_deleteCameraIdList(list);
    ACameraManager_delete(manager);
    return (*env)->NewStringUTF(env, text);
}

// The library of every app with machine code has the glue of a native activity, which wants this.
void android_main(struct android_app* app) {}
