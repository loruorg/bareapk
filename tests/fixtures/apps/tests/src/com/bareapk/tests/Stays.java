package com.bareapk.tests;

import android.app.Instrumentation;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;
import android.view.accessibility.AccessibilityNodeInfo;

/**
 * Tests that never end by themselves, as the server of a tool that controls apps. They can press a key at the start, and keep
 * to themselves what they see.
 */
public class Stays extends Instrumentation {
    private int key;
    private boolean isQuiet;

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        key = Integer.parseInt(arguments.getString("press", "0"));
        isQuiet = arguments.containsKey("quiet");
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        waitForIdleSync();
        Log.i("Stopped", "the tool is ready");
        String seen = "";
        while (true) {
            AccessibilityNodeInfo root = getUiAutomation().getRootInActiveWindow();
            String now = root == null ? seen : root.getPackageName().toString();
            if (!now.equals(seen) && !isQuiet) {
                Log.i("Stopped", "the tool sees " + now);
                seen = now;
            }
            if (key != 0 && root != null) {
                Log.i("Stopped", "the tool pressed a key: " + press(KeyEvent.ACTION_DOWN) + " " + press(KeyEvent.ACTION_UP));
                key = 0;
            }
            try {
                Thread.sleep(50);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    private boolean press(int action) {
        return getUiAutomation().injectInputEvent(new KeyEvent(action, key), true);
    }
}
