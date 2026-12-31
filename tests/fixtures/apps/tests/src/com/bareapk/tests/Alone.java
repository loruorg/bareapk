package com.bareapk.tests;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.util.Log;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.util.List;
import java.util.concurrent.TimeoutException;

/** Tests from outside: they know the app only by what is on the screen, as tools that control any app do. */
public class Alone extends Instrumentation {
    private static final String RIGHT = "android.permission.WRITE_SECURE_SETTINGS";

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        // This thread runs beside the one that makes the application.
        waitForIdleSync();
        Log.i("Tests", "alone in " + getTargetContext().getPackageName());
        UiAutomation automation = getUiAutomation();
        AccessibilityServiceInfo info = automation.getServiceInfo();
        info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS;
        automation.setServiceInfo(info);
        getContext().startActivity(new Intent(Intent.ACTION_MAIN).putExtra("by", "a tool")
                .setComponent(new ComponentName("com.bareapk.tested", "com.bareapk.tested.Tested"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        AccessibilityNodeInfo button = find(automation, "com.bareapk.tested", "Press");
        try {
            automation.waitForIdle(200, 5000);
        } catch (TimeoutException e) {
            Log.i("Tests", "the app is never quiet");
        }
        List<AccessibilityWindowInfo> windows = automation.getWindows();
        Log.i("Tests", "windows " + windows.size() + " " + windows.get(0).getRoot().getPackageName());
        Tool.tap(automation, Tool.boundsOf(button));
        find(automation, "com.bareapk.tested", "Pressed");
        Log.i("Tests", "seen");
        Log.i("Tests", "command " + Tool.run(automation, "pidof com.bareapk.tests").matches("[0-9]+"));
        automation.adoptShellPermissionIdentity(RIGHT);
        boolean with = mayWrite();
        automation.dropShellPermissionIdentity();
        Log.i("Tests", "rights of the shell " + with + " then " + mayWrite());
        throw new IllegalStateException("a test that fails ends the process");
    }

    private boolean mayWrite() {
        return getContext().checkSelfPermission(RIGHT) == PackageManager.PERMISSION_GRANTED;
    }

    private AccessibilityNodeInfo find(UiAutomation automation, String app, String text) {
        while (true) {
            AccessibilityNodeInfo root = automation.getRootInActiveWindow();
            if (root != null && app.contentEquals(root.getPackageName())) {
                for (AccessibilityNodeInfo node : root.findAccessibilityNodeInfosByText(text)) {
                    if (text.equalsIgnoreCase(String.valueOf(node.getText()))) {
                        return node;
                    }
                }
            }
            try {
                Thread.sleep(20);
            } catch (InterruptedException e) {
                throw new IllegalStateException(e);
            }
        }
    }
}
