package com.bareapk.twins;

import android.app.Application;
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
        say("application of " + shortName() + ", count " + count);
    }
}
