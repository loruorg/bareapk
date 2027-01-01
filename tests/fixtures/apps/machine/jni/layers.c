// Layers that the app puts on the screen by itself, inside of its window.
#include <android/log.h>
#include <android/surface_control.h>
#include <dlfcn.h>
#include <pthread.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Machine", __VA_ARGS__)

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t changed = PTHREAD_COND_INITIALIZER;
static ASurfaceControl* layer;
static int done;

static void on_commit(void* context, ASurfaceTransactionStats* stats) {
    LOG("layer taken, %s, in time %d", (const char*)context, ASurfaceTransactionStats_getLatchTime(stats) > 0);
}

static void on_complete(void* context, ASurfaceTransactionStats* stats) {
    ASurfaceControl** all = NULL;
    size_t count = 0;
    ASurfaceTransactionStats_getASurfaceControls(stats, &all, &count);
    LOG("layer shown, %s, %zu layers, own %d, fences %d %d", (const char*)context, count, count > 0 && all[0] == layer,
        ASurfaceTransactionStats_getPresentFenceFd(stats),
        count > 0 ? ASurfaceTransactionStats_getPreviousReleaseFenceFd(stats, all[0]) : 0);
    ASurfaceTransactionStats_releaseASurfaceControls(all);
    pthread_mutex_lock(&lock);
    done++;
    pthread_cond_signal(&changed);
    pthread_mutex_unlock(&lock);
}

static void wait_for(int count) {
    pthread_mutex_lock(&lock);
    while (done < count) pthread_cond_wait(&changed, &lock);
    pthread_mutex_unlock(&lock);
}

void show_layers(ANativeWindow* window) {
    layer = ASurfaceControl_createFromWindow(window, "rose");
    ASurfaceControl* inner = ASurfaceControl_create(layer, "inner");
    AHardwareBuffer_Desc wish = {.width = 4, .height = 2, .layers = 1, .format = AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM,
                                 .usage = AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN | AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE};
    AHardwareBuffer* buffer = NULL;
    AHardwareBuffer_allocate(&wish, &buffer);
    void* pixels = NULL;
    AHardwareBuffer_lock(buffer, AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN, -1, NULL, &pixels);
    for (int i = 0; i < 8; i++) ((uint32_t*)pixels)[i] = 0xff00ffff;
    AHardwareBuffer_unlock(buffer, NULL);
    ASurfaceTransaction* t = ASurfaceTransaction_create();
    // This one came with Android 12.
    void (*set_on_commit)(ASurfaceTransaction*, void*, ASurfaceTransaction_OnCommit) =
        dlsym(RTLD_DEFAULT, "ASurfaceTransaction_setOnCommit");
    ARect from = {0, 0, 4, 2}, to = {10, 20, 110, 70};
    ASurfaceTransaction_setBuffer(t, layer, buffer, -1);
    ASurfaceTransaction_setGeometry(t, layer, &from, &to, 0);
    ASurfaceTransaction_setZOrder(t, layer, 1);
    ASurfaceTransaction_setVisibility(t, layer, ASURFACE_TRANSACTION_VISIBILITY_SHOW);
    ASurfaceTransaction_setBufferTransparency(t, layer, ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE);
    if (set_on_commit != NULL) set_on_commit(t, "first", on_commit);
    ASurfaceTransaction_setOnComplete(t, "first", on_complete);
    ASurfaceTransaction_apply(t);
    wait_for(1);
    // The same transaction again, now with two layers, which leave the window.
    ASurfaceTransaction_reparent(t, layer, NULL);
    ASurfaceTransaction_reparent(t, inner, NULL);
    ASurfaceTransaction_setOnComplete(t, "second", on_complete);
    ASurfaceTransaction_apply(t);
    wait_for(2);
    ASurfaceTransaction_delete(t);
    ASurfaceControl_release(inner);
    ASurfaceControl_release(layer);
    AHardwareBuffer_release(buffer);
}
