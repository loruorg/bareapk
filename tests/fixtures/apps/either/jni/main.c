// Knows Vulkan and OpenGL ES, as most engines do. It asks for Vulkan first, and makes its window green with OpenGL ES without it.

#include <EGL/egl.h>
#include <GLES2/gl2.h>
#include <android/log.h>
#include <android_native_app_glue.h>
#include <vulkan/vulkan.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Either", __VA_ARGS__)

static int has_vulkan(void) {
    VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    VkInstance instance;
    VkResult made = vkCreateInstance(&info, NULL, &instance);
    LOG("Vulkan %d", made);
    return made == VK_SUCCESS;
}

static void draw(ANativeWindow* window) {
    EGLDisplay display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    eglInitialize(display, NULL, NULL);
    const EGLint wishes[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_NONE};
    const EGLint version[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLConfig config;
    EGLint count = 0;
    eglChooseConfig(display, wishes, &config, 1, &count);
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, version);
    EGLSurface surface = eglCreateWindowSurface(display, config, window, NULL);
    eglMakeCurrent(display, surface, surface, context);
    glClearColor(0, 1, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    EGLBoolean shown = eglSwapBuffers(display, surface);
    LOG("OpenGL ES %d %d %d", count, shown, glGetError());
}

static void on_command(struct android_app* app, int32_t command) {
    if (command == APP_CMD_INIT_WINDOW && !has_vulkan()) draw(app->window);
}

void android_main(struct android_app* app) {
    app->onAppCmd = on_command;
    while (!app->destroyRequested) {
        struct android_poll_source* source = NULL;
        ALooper_pollOnce(-1, NULL, NULL, (void**)&source);
        if (source != NULL) source->process(app, source);
    }
}
