package com.bareapk.graphics;

import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;

/** A context of OpenGL ES that belongs to the thread which makes it. */
final class Offscreen {
    final EGLDisplay display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
    final EGLConfig config;
    final EGLContext context;
    final EGLSurface surface;

    /** Draws into a window, or into memory of 16 by 16 pixels when it is null. */
    Offscreen(Object window) {
        int[] version = new int[2];
        EGL14.eglInitialize(display, version, 0, version, 1);
        int[] wishes = {
            EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_ALPHA_SIZE, 8,
            EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
            EGL14.EGL_SURFACE_TYPE, EGL14.EGL_WINDOW_BIT | EGL14.EGL_PBUFFER_BIT, EGL14.EGL_NONE
        };
        EGLConfig[] found = new EGLConfig[1];
        int[] count = new int[1];
        EGL14.eglChooseConfig(display, wishes, 0, found, 0, 1, count, 0);
        config = found[0];
        int[] kind = {EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE};
        context = EGL14.eglCreateContext(display, config, EGL14.EGL_NO_CONTEXT, kind, 0);
        int[] size = {EGL14.EGL_WIDTH, 16, EGL14.EGL_HEIGHT, 16, EGL14.EGL_NONE};
        surface =
                window == null
                        ? EGL14.eglCreatePbufferSurface(display, config, size, 0)
                        : EGL14.eglCreateWindowSurface(display, config, window, new int[] {EGL14.EGL_NONE}, 0);
        if (!EGL14.eglMakeCurrent(display, surface, surface, context)) {
            throw new IllegalStateException("eglMakeCurrent " + EGL14.eglGetError());
        }
    }

    boolean show() {
        return EGL14.eglSwapBuffers(display, surface);
    }

    void close() {
        EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT);
        EGL14.eglDestroySurface(display, surface);
        EGL14.eglDestroyContext(display, context);
        EGL14.eglReleaseThread();
    }
}
