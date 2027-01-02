package com.example.facts;

import android.app.ActivityManager;
import android.content.Context;
import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;
import android.opengl.GLES20;
import android.opengl.GLES30;
import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;
import java.util.TreeSet;

/** What the graphics card says about itself. */
final class Graphics {
    private Graphics() {}

    /** The words of a list in one order, because the order says nothing. */
    private static String sorted(String list) {
        return list == null ? null : String.join(" ", new TreeSet<>(Arrays.asList(list.trim().split("\\s+"))));
    }

    private static Map<String, String> pairs(String lines) {
        Map<String, String> out = new HashMap<>();
        if (lines != null) {
            for (String line : lines.split("\n")) {
                String[] pair = line.split("\t", 2);
                if (pair.length == 2) {
                    out.put(pair[0], pair[1].trim());
                }
            }
        }
        return out;
    }

    static void ask(Table table, Context context) {
        Map<String, String> c = pairs(Machine.graphics());
        for (String one : new String[] {"vendor", "renderer", "version", "language", "egl_vendor", "egl_version"}) {
            table.ask("graphics." + one, "C", () -> c.get(one));
        }
        // `dumpsys` prints the three in one line, and each of them can have a comma.
        table.ask("graphics.line", "C", () -> c.get("vendor") + ", " + c.get("renderer") + ", " + c.get("version"));
        table.ask("graphics.extensions", "C", () -> sorted(c.get("extensions")));
        table.ask("graphics.extensions", "C, one by one", () -> sorted(c.get("extensions one by one")));
        table.ask("graphics.egl_extensions", "C", () -> sorted(c.get("egl_extensions")));
        c.forEach((name, value) -> {
            if (name.startsWith("GL_MAX_")) {
                table.ask("graphics.limits." + name, "C", () -> value);
            }
        });
        java(table);
        ActivityManager manager = context.getSystemService(ActivityManager.class);
        int wanted = manager.getDeviceConfigurationInfo().reqGlEsVersion;
        table.ask("graphics.api", "ConfigurationInfo", () -> (wanted >> 16) + "." + (wanted & 0xffff));
        table.ask("graphics.api", "ro.opengles.version", () -> {
            int all = Integer.parseInt(Ways.getprop("ro.opengles.version"));
            return (all >> 16) + "." + (all & 0xffff);
        });
        table.ask("graphics.api", "GL_VERSION", () -> c.get("version").split(" ")[2]);
        Map<String, String> vulkan = pairs(Machine.vulkan());
        vulkan.forEach((name, value) -> table.ask("graphics.vulkan." + name, "vkGetPhysicalDeviceProperties", () -> value));
    }

    /** The same over the classes of Java. */
    private static void java(Table table) {
        EGLDisplay display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
        EGL14.eglInitialize(display, null, 0, null, 0);
        EGLConfig[] configs = new EGLConfig[1];
        int[] wanted = {EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_SURFACE_TYPE, EGL14.EGL_PBUFFER_BIT,
            EGL14.EGL_NONE};
        EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, new int[1], 0);
        int[] third = {EGL14.EGL_CONTEXT_CLIENT_VERSION, 3, EGL14.EGL_NONE};
        EGLContext context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT, third, 0);
        int[] small = {EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE};
        EGLSurface surface = EGL14.eglCreatePbufferSurface(display, configs[0], small, 0);
        EGL14.eglMakeCurrent(display, surface, surface, context);
        String way = "Java";
        table.ask("graphics.vendor", way, () -> GLES20.glGetString(GLES20.GL_VENDOR));
        table.ask("graphics.renderer", way, () -> GLES20.glGetString(GLES20.GL_RENDERER));
        table.ask("graphics.version", way, () -> GLES20.glGetString(GLES20.GL_VERSION));
        table.ask("graphics.language", way, () -> GLES20.glGetString(GLES20.GL_SHADING_LANGUAGE_VERSION));
        table.ask("graphics.extensions", way, () -> sorted(GLES20.glGetString(GLES20.GL_EXTENSIONS)));
        table.ask("graphics.egl_vendor", way, () -> EGL14.eglQueryString(display, EGL14.EGL_VENDOR));
        table.ask("graphics.egl_version", way, () -> EGL14.eglQueryString(display, EGL14.EGL_VERSION));
        table.ask("graphics.egl_extensions", way, () -> sorted(EGL14.eglQueryString(display, EGL14.EGL_EXTENSIONS)));
        Map<String, Integer> limits = Map.of("GL_MAX_TEXTURE_SIZE", GLES20.GL_MAX_TEXTURE_SIZE,
                "GL_MAX_RENDERBUFFER_SIZE", GLES20.GL_MAX_RENDERBUFFER_SIZE,
                "GL_MAX_TEXTURE_IMAGE_UNITS", GLES20.GL_MAX_TEXTURE_IMAGE_UNITS,
                "GL_MAX_VERTEX_ATTRIBS", GLES20.GL_MAX_VERTEX_ATTRIBS,
                "GL_MAX_SAMPLES", GLES30.GL_MAX_SAMPLES);
        limits.forEach((name, number) -> table.ask("graphics.limits." + name, way, () -> {
            int[] out = new int[1];
            GLES20.glGetIntegerv(number, out, 0);
            return out[0];
        }));
        EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT);
        EGL14.eglDestroySurface(display, surface);
        EGL14.eglDestroyContext(display, context);
    }
}
