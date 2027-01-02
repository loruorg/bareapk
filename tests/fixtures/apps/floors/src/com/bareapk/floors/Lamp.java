package com.bareapk.floors;

import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;
import android.opengl.GLES20;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;

/** Draws with OpenGL ES in each process. Nobody closes the context, so the end of the process has to. */
final class Lamp {
    private static final int SIZE = 16;

    private Lamp() {}

    /** The color in the middle of a picture that was filled with it. */
    static String light() {
        EGLDisplay display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
        int[] version = new int[2];
        EGL14.eglInitialize(display, version, 0, version, 1);
        int[] wishes = {
            EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
            EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_SURFACE_TYPE, EGL14.EGL_PBUFFER_BIT, EGL14.EGL_NONE
        };
        EGLConfig[] found = new EGLConfig[1];
        EGL14.eglChooseConfig(display, wishes, 0, found, 0, 1, new int[1], 0);
        int[] kind = {EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE};
        EGLContext context = EGL14.eglCreateContext(display, found[0], EGL14.EGL_NO_CONTEXT, kind, 0);
        int[] size = {EGL14.EGL_WIDTH, SIZE, EGL14.EGL_HEIGHT, SIZE, EGL14.EGL_NONE};
        EGLSurface surface = EGL14.eglCreatePbufferSurface(display, found[0], size, 0);
        if (!EGL14.eglMakeCurrent(display, surface, surface, context)) return "no context, " + EGL14.eglGetError();
        GLES20.glClearColor(1, 0.2f, 0, 1);
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT);
        ByteBuffer pixel = ByteBuffer.allocateDirect(4).order(ByteOrder.BIG_ENDIAN);
        GLES20.glReadPixels(SIZE / 2, SIZE / 2, 1, 1, GLES20.GL_RGBA, GLES20.GL_UNSIGNED_BYTE, pixel);
        return Integer.toHexString(pixel.getInt(0)) + " " + GLES20.glGetError();
    }
}
