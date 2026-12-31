package com.bareapk.tests;

import android.app.Instrumentation;
import android.app.UiAutomation;
import android.graphics.Rect;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.nio.charset.StandardCharsets;

/** What both kinds of tests need. */
final class Tool {
    private Tool() {}

    static Rect boundsOf(View view) {
        int[] at = new int[2];
        view.getLocationOnScreen(at);
        return new Rect(at[0], at[1], at[0] + view.getWidth(), at[1] + view.getHeight());
    }

    static Rect boundsOf(AccessibilityNodeInfo node) {
        Rect out = new Rect();
        node.getBoundsInScreen(out);
        return out;
    }

    private static MotionEvent finger(int action, long down, Rect at) {
        MotionEvent event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, at.centerX(), at.centerY(), 0);
        event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        return event;
    }

    static void tap(Instrumentation tests, View view) {
        long now = SystemClock.uptimeMillis();
        tests.sendPointerSync(finger(MotionEvent.ACTION_DOWN, now, boundsOf(view)));
        tests.sendPointerSync(finger(MotionEvent.ACTION_UP, now, boundsOf(view)));
        tests.waitForIdleSync();
    }

    static void tap(UiAutomation automation, Rect at) {
        long now = SystemClock.uptimeMillis();
        automation.injectInputEvent(finger(MotionEvent.ACTION_DOWN, now, at), true);
        automation.injectInputEvent(finger(MotionEvent.ACTION_UP, now, at), true);
    }

    static String run(UiAutomation automation, String command) {
        try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))) {
            return new String(in.readAllBytes(), StandardCharsets.UTF_8).trim();
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }
}
