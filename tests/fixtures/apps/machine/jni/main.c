// An app without Java code, on `NativeActivity` and the glue code of the NDK.

#include <android/asset_manager.h>
#include <android/choreographer.h>
#include <android/configuration.h>
#include <android/log.h>
#include <android_native_app_glue.h>
#include <dlfcn.h>
#include <pthread.h>
#include <string.h>
#include <unistd.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Machine", __VA_ARGS__)

static const char* const COMMANDS[] = {"input", "window", "window gone", "window resized", "window redraw", "content rect",
    "focus", "focus lost", "configuration", "low memory", "start", "resume", "save state", "pause", "stop", "destroy"};

// In the other files.
void share_buffers(void);
void ask_names(void);
void show_layers(ANativeWindow* window);
void share_memory(void);

static void fill(ANativeWindow_Buffer* b, ARect r, uint32_t color) {
    uint32_t* line = (uint32_t*)b->bits + (size_t)r.top * b->stride;
    for (int y = r.top; y < r.bottom; y++, line += b->stride) {
        for (int x = r.left; x < r.right; x++) line[x] = color;
    }
}

static void draw(ANativeWindow* window) {
    ANativeWindow_Buffer b;
    // Smaller pictures on the same window: touches still count in the size of the window.
    ANativeWindow_setBuffersGeometry(window, 270, 600, WINDOW_FORMAT_RGBA_8888);
    ANativeWindow_lock(window, &b, NULL);
    LOG("small buffer %dx%d in a window %dx%d", b.width, b.height, ANativeWindow_getWidth(window),
        ANativeWindow_getHeight(window));
    ANativeWindow_unlockAndPost(window);
    ANativeWindow_setBuffersGeometry(window, 0, 0, WINDOW_FORMAT_RGBA_8888);
    if (ANativeWindow_lock(window, &b, NULL) != 0) {
        LOG("no buffer");
        return;
    }
    LOG("buffer %dx%d format %d wide %d", b.width, b.height, b.format, b.stride >= b.width);
    ARect all = {0, 0, b.width, b.height};
    fill(&b, all, 0xff2040c0);
    ANativeWindow_unlockAndPost(window);
    // The part outside of the changed rectangle comes from the picture before.
    ARect part = {100, 100, 200, 200};
    ANativeWindow_lock(window, &b, &part);
    uint32_t* bits = b.bits;
    LOG("before %08x at %d,%d", bits[50 * b.stride + 50], part.left, part.top);
    fill(&b, part, 0xff00ff00);
    ANativeWindow_unlockAndPost(window);
}

static void on_command(struct android_app* app, int32_t command) {
    LOG("%s", COMMANDS[command]);
    if (command == APP_CMD_INIT_WINDOW) {
        LOG("window %dx%d", ANativeWindow_getWidth(app->window), ANativeWindow_getHeight(app->window));
        draw(app->window);
        show_layers(app->window);
    } else if (command == APP_CMD_CONFIG_CHANGED) {
        LOG("now %d wide", AConfiguration_getScreenWidthDp(app->config));
    }
}

static int32_t on_input(struct android_app* app, AInputEvent* event) {
    (void)app;
    if (AInputEvent_getType(event) == AINPUT_EVENT_TYPE_KEY) {
        int code = AKeyEvent_getKeyCode(event);
        LOG("key %d %s", code, AKeyEvent_getAction(event) == AKEY_EVENT_ACTION_DOWN ? "down" : "up");
        return code != AKEYCODE_BACK;
    }
    LOG("touch %d of %zu at %.0f,%.0f finger %d source %x", AMotionEvent_getAction(event) & AMOTION_EVENT_ACTION_MASK,
        AMotionEvent_getPointerCount(event), AMotionEvent_getX(event, 0), AMotionEvent_getY(event, 0),
        AMotionEvent_getPointerId(event, 0), AInputEvent_getSource(event));
    return 1;
}

static void read_assets(AAssetManager* assets) {
    AAssetDir* dir = AAssetManager_openDir(assets, "words");
    for (const char* name; (name = AAssetDir_getNextFileName(dir)) != NULL;) {
        char path[64] = "words/", text[64] = "";
        strlcat(path, name, sizeof path);
        AAsset* a = AAssetManager_open(assets, path, AASSET_MODE_STREAMING);
        int n = AAsset_read(a, text, 3);
        AAsset_seek(a, 1, SEEK_SET);
        const char* all = AAsset_getBuffer(a);
        LOG("asset %s: %ld bytes, %d read '%s', starts with %c", name, (long)AAsset_getLength(a), n, text, all[0]);
        AAsset_close(a);
    }
    AAssetDir_close(dir);
    LOG("no asset %p", AAssetManager_open(assets, "nothing", AASSET_MODE_BUFFER));
}

// The functions for fonts came with Android 10, so an app for older versions looks for them.
static void* android;
#define FIND(type, name, ...) type (*name)(__VA_ARGS__) = (type (*)(__VA_ARGS__))dlsym(android, #name)

static void find_font(const char* name, const uint16_t* text, int len, int weight, int italic) {
    FIND(void*, AFontMatcher_create, void);
    FIND(void, AFontMatcher_setStyle, void*, uint16_t, _Bool);
    FIND(void, AFontMatcher_setLocales, void*, const char*);
    FIND(void*, AFontMatcher_match, void*, const char*, const uint16_t*, uint32_t, uint32_t*);
    FIND(void, AFontMatcher_destroy, void*);
    FIND(const char*, AFont_getFontFilePath, void*);
    FIND(uint16_t, AFont_getWeight, void*);
    FIND(_Bool, AFont_isItalic, void*);
    FIND(size_t, AFont_getAxisCount, void*);
    FIND(uint32_t, AFont_getAxisTag, void*, uint32_t);
    FIND(float, AFont_getAxisValue, void*, uint32_t);
    FIND(void, AFont_close, void*);
    void* matcher = AFontMatcher_create();
    AFontMatcher_setStyle(matcher, weight, italic);
    AFontMatcher_setLocales(matcher, "en-US");
    uint32_t run = 0;
    void* font = AFontMatcher_match(matcher, name, text, len, &run);
    int wght = 0;
    for (size_t i = 0; i < AFont_getAxisCount(font); i++) {
        if (AFont_getAxisTag(font, i) == 0x77676874) wght = AFont_getAxisValue(font, i);
    }
    LOG("font %s weight %d italic %d axis %d for %u of %d", AFont_getFontFilePath(font), AFont_getWeight(font),
        AFont_isItalic(font), wght, run, len);
    AFont_close(font);
    AFontMatcher_destroy(matcher);
}

static void read_fonts(void) {
    android = dlopen("libandroid.so", RTLD_NOW);
    static const uint16_t WORD[] = {'T', 'u', 'l', 'i', 'p', 0xd83c, 0xdf37};
    find_font("sans-serif", WORD, 7, 400, 0);
    find_font("sans-serif", WORD, 5, 700, 1);
    find_font("no such name", WORD + 5, 2, 400, 0);
    FIND(void*, ASystemFontIterator_open, void);
    FIND(void*, ASystemFontIterator_next, void*);
    FIND(void, ASystemFontIterator_close, void*);
    FIND(const char*, AFont_getFontFilePath, void*);
    FIND(void, AFont_close, void*);
    void* all = ASystemFontIterator_open();
    int count = 0, there = 0;
    for (void* font; (font = ASystemFontIterator_next(all)) != NULL; count++) {
        there += access(AFont_getFontFilePath(font), R_OK) == 0;
        AFont_close(font);
    }
    ASystemFontIterator_close(all);
    LOG("many fonts %d, all there %d", count > 50, count == there);
}

static void describe(AConfiguration* c) {
    char language[3] = "", country[3] = "";
    AConfiguration_getLanguage(c, language);
    AConfiguration_getCountry(c, country);
    LOG("%s-%s density %d api %d %s", language, country, AConfiguration_getDensity(c), AConfiguration_getSdkVersion(c),
        AConfiguration_getOrientation(c) == ACONFIGURATION_ORIENTATION_PORT ? "portrait" : "landscape");
}

static int on_pipe(int fd, int events, void* data) {
    char c = 0;
    read(fd, &c, 1);
    LOG("pipe %c events %d %s", c, events, (const char*)data);
    close(fd);
    return 0;
}

// A thread with a looper of its own, which nobody else uses.
static void wait_for_pipes(void) {
    ALooper* looper = ALooper_prepare(ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
    LOG("empty poll %d", ALooper_pollOnce(0, NULL, NULL, NULL));
    int ends[2], other[2], fd = 0, events = 0;
    void* data = NULL;
    pipe(ends);
    pipe(other);
    ALooper_addFd(looper, ends[0], ALOOPER_POLL_CALLBACK, ALOOPER_EVENT_INPUT, on_pipe, "data");
    write(ends[1], "x", 1);
    LOG("poll %d", ALooper_pollOnce(1000, NULL, NULL, NULL));
    ALooper_addFd(looper, other[0], 7, ALOOPER_EVENT_INPUT, NULL, "more");
    write(other[1], "y", 1);
    int ident = ALooper_pollOnce(1000, &fd, &events, &data);
    LOG("poll %d same %d events %d %s", ident, fd == other[0], events, (const char*)data);
    LOG("removed %d %d", ALooper_removeFd(looper, other[0]), ALooper_removeFd(looper, other[0]));
    ALooper_wake(looper);
    LOG("woken poll %d", ALooper_pollOnce(1000, NULL, NULL, NULL));
    close(ends[1]);
    close(other[0]);
    close(other[1]);
}

/** Some toolkits read a field of a NinePatch by reflection, take it for the address of its data, and write there. */
static void read_patch(JNIEnv* env) {
    const int8_t head[4] = {0, 2, 2, 9};
    int32_t data[8 + 2 + 2 + 9] = {0, 0, 0, 5, 6, 7, 8, 0, 1, 3, 1, 2};
    memcpy(data, head, sizeof head);
    for (int i = 0; i < 9; i++) data[12 + i] = i;
    jbyteArray bytes = (*env)->NewByteArray(env, sizeof data);
    (*env)->SetByteArrayRegion(env, bytes, 0, sizeof data, (const jbyte*)data);
    jclass class = (*env)->FindClass(env, "android/graphics/NinePatch");
    jmethodID new = (*env)->GetMethodID(env, class, "<init>", "(Landroid/graphics/Bitmap;[B)V");
    jobject patch = (*env)->NewObject(env, class, new, NULL, bytes);
    jobject field = (*env)->ToReflectedField(env, class, (*env)->GetFieldID(env, class, "mNativeChunk", "J"), JNI_FALSE);
    jclass fields = (*env)->GetObjectClass(env, field);
    (*env)->CallVoidMethod(env, field, (*env)->GetMethodID(env, fields, "setAccessible", "(Z)V"), JNI_TRUE);
    jmethodID get = (*env)->GetMethodID(env, fields, "getLong", "(Ljava/lang/Object;)J");
    jlong place = (*env)->CallLongMethod(env, field, get, patch);
    int8_t* known = (int8_t*)(intptr_t)place;
    int32_t* words = (int32_t*)known;
    known[0] = 1;
    words[1] = 32;
    LOG("patch %d %d %d padding %d column %d color %d", known[1], known[2], known[3], words[3], words[9], words[20]);
}

/** A phone names only processor types of the family of this code. Some loaders take the wrong library otherwise. */
static int is_one_family(JNIEnv* env) {
#if defined(__x86_64__)
    const int own = 1;
#else
    const int own = 0;
#endif
    jclass build = (*env)->FindClass(env, "android/os/Build");
    jfieldID field = (*env)->GetStaticFieldID(env, build, "SUPPORTED_ABIS", "[Ljava/lang/String;");
    jobjectArray all = (*env)->GetStaticObjectField(env, build, field);
    int count = (*env)->GetArrayLength(env, all);
    for (int i = 0; i < count; i++) {
        jstring name = (*env)->GetObjectArrayElement(env, all, i);
        const char* text = (*env)->GetStringUTFChars(env, name, NULL);
        int is_intel = strncmp(text, "x86", 3) == 0;
        (*env)->ReleaseStringUTFChars(env, name, text);
        if (is_intel != own) return 0;
    }
    return count > 0;
}

static void* ask_java(void* argument) {
    ANativeActivity* activity = argument;
    JNIEnv* env;
    (*activity->vm)->AttachCurrentThread(activity->vm, &env, NULL);
    jclass class = (*env)->GetObjectClass(env, activity->clazz);
    jmethodID get = (*env)->GetMethodID(env, class, "getPackageName", "()Ljava/lang/String;");
    jstring name = (*env)->CallObjectMethod(env, activity->clazz, get);
    const char* text = (*env)->GetStringUTFChars(env, name, NULL);
    LOG("package %s", text);
    (*env)->ReleaseStringUTFChars(env, name, text);
    read_patch(env);
    LOG("one family %d", is_one_family(env));
    (*activity->vm)->DetachCurrentThread(activity->vm);
    wait_for_pipes();
    return NULL;
}

static void on_frame(int64_t time, void* data) {
    int* frames = data;
    LOG("frame %d %d", ++*frames, time > 0);
}

// Libraries that few apps use. A program that links with one of them does not start without it.
static void rare_libraries(JavaVM* vm) {
    static const char* const names[] = {
        "libamidi.so", "libbinder_ndk.so", "libneuralnetworks.so", "libsync.so", "libOpenMAXAL.so", "libnativehelper.so"};
    int found = 0;
    void* last = NULL;
    for (int i = 0; i < 6; i++) found += (last = dlopen(names[i], RTLD_NOW)) != NULL;
    jint (*runtimes)(JavaVM**, jsize, jsize*) = last ? dlsym(last, "JNI_GetCreatedJavaVMs") : NULL;
    JavaVM* own = NULL;
    jsize count = 0;
    jint answer = runtimes ? runtimes(&own, 1, &count) : -9;
    LOG("libraries %d runtimes %d %d same %d", found, answer, count, own == vm);
}

void android_main(struct android_app* app) {
    app->onAppCmd = on_command;
    app->onInputEvent = on_input;
    describe(app->config);
    read_assets(app->activity->assetManager);
    read_fonts();
    share_buffers();
    ask_names();
    share_memory();
    LOG("files %s", strrchr(app->activity->internalDataPath, '/') + 1);
    rare_libraries(app->activity->vm);
    pthread_t thread;
    pthread_create(&thread, NULL, ask_java, app->activity);
    pthread_join(thread, NULL);
    int frames = 0;
    AChoreographer_postFrameCallback64(AChoreographer_getInstance(), on_frame, &frames);
    // The commands of the main thread stay in their pipe until here.
    ALooper_removeFd(app->looper, app->msgread);
    while (frames == 0) ALooper_pollOnce(-1, NULL, NULL, NULL);
    ALooper_addFd(app->looper, app->msgread, LOOPER_ID_MAIN, ALOOPER_EVENT_INPUT, NULL, &app->cmdPollSource);
    while (!app->destroyRequested) {
        struct android_poll_source* source = NULL;
        if (ALooper_pollOnce(-1, NULL, NULL, (void**)&source) >= 0 && source != NULL) source->process(app, source);
    }
    LOG("end");
}
