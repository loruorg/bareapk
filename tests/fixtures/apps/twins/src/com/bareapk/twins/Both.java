package com.bareapk.twins;

import android.app.ActivityManager;
import android.app.Application;
import android.os.Process;
import android.util.Log;

/** Each process has an application and static fields of its own. */
public class Both extends Application {
    static int count;

    static String shortName() {
        return getProcessName().replace("com.bareapk.", "");
    }

    static void say(String text) {
        Log.i("Twins", text);
    }

    @Override public void onCreate() {
        super.onCreate();
        say("application of " + listed() + ", count " + count);
    }

    /** Older apps look for their own number in this way. */
    private String listed() {
        for (ActivityManager.RunningAppProcessInfo info : getSystemService(ActivityManager.class).getRunningAppProcesses()) {
            if (info.pid == Process.myPid()) return info.processName.replace("com.bareapk.", "");
        }
        return "nobody";
    }
}
