package com.bareapk.tests;

import android.app.Instrumentation;
import android.os.Bundle;
import android.util.Log;
import android.view.accessibility.AccessibilityNodeInfo;

/** Tests that never end by themselves, as the server of a tool that controls apps. */
public class Stays extends Instrumentation {
    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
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
            if (!now.equals(seen)) {
                Log.i("Stopped", "the tool sees " + now);
                seen = now;
            }
            try {
                Thread.sleep(50);
            } catch (InterruptedException e) {
                return;
            }
        }
    }
}
