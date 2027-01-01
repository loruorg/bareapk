// What EGL, OpenGL ES and Vulkan say about the graphics card. The libraries are opened by name, as engines of games do it.

#include <EGL/egl.h>
#include <GLES3/gl3.h>
#include <dlfcn.h>
#include <jni.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define ROOM (256 << 10)
#define LOAD(library, type, name) type name##_ = (type)dlsym(library, #name)

static char out[ROOM];

static void say(const char *name, const char *form, ...) {
    size_t at = strlen(out);
    at += snprintf(out + at, ROOM - at, "%s\t", name);
    va_list all;
    va_start(all, form);
    at += vsnprintf(out + at, ROOM - at, form, all);
    va_end(all);
    if (at < ROOM - 1) strcpy(out + at, "\n");
}

typedef const GLubyte *(*GetString)(GLenum);
typedef const GLubyte *(*GetStringi)(GLenum, GLuint);
typedef void (*GetIntegerv)(GLenum, GLint *);

JNIEXPORT jstring JNICALL Java_com_example_facts_Machine_graphics(JNIEnv *env, jclass class) {
    out[0] = 0;
    void *egl = dlopen("libEGL.so", RTLD_NOW), *gl = dlopen("libGLESv2.so", RTLD_NOW);
    if (!egl || !gl) return NULL;
    LOAD(egl, EGLDisplay (*)(EGLNativeDisplayType), eglGetDisplay);
    LOAD(egl, EGLBoolean (*)(EGLDisplay, EGLint *, EGLint *), eglInitialize);
    LOAD(egl, EGLBoolean (*)(EGLDisplay, const EGLint *, EGLConfig *, EGLint, EGLint *), eglChooseConfig);
    LOAD(egl, EGLContext (*)(EGLDisplay, EGLConfig, EGLContext, const EGLint *), eglCreateContext);
    LOAD(egl, EGLSurface (*)(EGLDisplay, EGLConfig, const EGLint *), eglCreatePbufferSurface);
    LOAD(egl, EGLBoolean (*)(EGLDisplay, EGLSurface, EGLSurface, EGLContext), eglMakeCurrent);
    LOAD(egl, const char *(*)(EGLDisplay, EGLint), eglQueryString);
    LOAD(egl, EGLBoolean (*)(EGLDisplay, EGLContext), eglDestroyContext);
    LOAD(egl, EGLBoolean (*)(EGLDisplay, EGLSurface), eglDestroySurface);
    LOAD(gl, GetString, glGetString);
    LOAD(gl, GetStringi, glGetStringi);
    LOAD(gl, GetIntegerv, glGetIntegerv);
    EGLDisplay display = eglGetDisplay_(EGL_DEFAULT_DISPLAY);
    EGLConfig config;
    EGLint count = 0;
    const EGLint wanted[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE};
    const EGLint third[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE}, small[] = {EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE};
    if (!eglInitialize_(display, NULL, NULL) || !eglChooseConfig_(display, wanted, &config, 1, &count) || !count) return NULL;
    EGLContext context = eglCreateContext_(display, config, EGL_NO_CONTEXT, third);
    EGLSurface surface = eglCreatePbufferSurface_(display, config, small);
    if (!eglMakeCurrent_(display, surface, surface, context)) return NULL;
    say("egl_vendor", "%s", eglQueryString_(display, EGL_VENDOR));
    say("egl_version", "%s", eglQueryString_(display, EGL_VERSION));
    say("egl_extensions", "%s", eglQueryString_(display, EGL_EXTENSIONS));
    say("vendor", "%s", glGetString_(GL_VENDOR));
    say("renderer", "%s", glGetString_(GL_RENDERER));
    say("version", "%s", glGetString_(GL_VERSION));
    say("language", "%s", glGetString_(GL_SHADING_LANGUAGE_VERSION));
    say("extensions", "%s", glGetString_(GL_EXTENSIONS));
    GLint number = 0;
    glGetIntegerv_(GL_NUM_EXTENSIONS, &number);
    size_t at = strlen(out);
    at += snprintf(out + at, ROOM - at, "extensions one by one\t");
    for (GLint i = 0; i < number && at < ROOM - 200; i++) at += snprintf(out + at, ROOM - at, "%s ", glGetStringi_(GL_EXTENSIONS, i));
    strcpy(out + at, "\n");
    const struct { const char *name; GLenum limit; } limits[] = {
        {"GL_MAX_TEXTURE_SIZE", GL_MAX_TEXTURE_SIZE}, {"GL_MAX_RENDERBUFFER_SIZE", GL_MAX_RENDERBUFFER_SIZE},
        {"GL_MAX_TEXTURE_IMAGE_UNITS", GL_MAX_TEXTURE_IMAGE_UNITS}, {"GL_MAX_VERTEX_ATTRIBS", GL_MAX_VERTEX_ATTRIBS},
        {"GL_MAX_SAMPLES", GL_MAX_SAMPLES},
    };
    for (size_t i = 0; i < sizeof limits / sizeof *limits; i++) {
        glGetIntegerv_(limits[i].limit, &number);
        say(limits[i].name, "%d", number);
    }
    eglMakeCurrent_(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroySurface_(display, surface);
    eglDestroyContext_(display, context);
    return (*env)->NewStringUTF(env, out);
}

JNIEXPORT jstring JNICALL Java_com_example_facts_Machine_vulkan(JNIEnv *env, jclass class) {
    out[0] = 0;
    void *vulkan = dlopen("libvulkan.so", RTLD_NOW);
    if (!vulkan) return NULL;
    LOAD(vulkan, PFN_vkCreateInstance, vkCreateInstance);
    LOAD(vulkan, PFN_vkEnumeratePhysicalDevices, vkEnumeratePhysicalDevices);
    LOAD(vulkan, PFN_vkGetPhysicalDeviceProperties, vkGetPhysicalDeviceProperties);
    LOAD(vulkan, PFN_vkDestroyInstance, vkDestroyInstance);
    if (!vkCreateInstance_ || !vkEnumeratePhysicalDevices_ || !vkGetPhysicalDeviceProperties_) return NULL;
    VkInstanceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    VkInstance instance;
    if (vkCreateInstance_(&info, NULL, &instance) != VK_SUCCESS) return NULL;
    uint32_t count = 1;
    VkPhysicalDevice device;
    vkEnumeratePhysicalDevices_(instance, &count, &device);
    if (count) {
        VkPhysicalDeviceProperties all;
        vkGetPhysicalDeviceProperties_(device, &all);
        say("name", "%s", all.deviceName);
        say("vendor", "%u", all.vendorID);
        say("device", "%u", all.deviceID);
        say("driver", "%u", all.driverVersion);
        say("api", "%u.%u.%u", VK_VERSION_MAJOR(all.apiVersion), VK_VERSION_MINOR(all.apiVersion), VK_VERSION_PATCH(all.apiVersion));
    }
    vkDestroyInstance_(instance, NULL);
    return (*env)->NewStringUTF(env, out);
}
