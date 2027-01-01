package com.bareapk.floors;

import android.app.Application;
import android.util.Log;

/** Each process has an application and static fields of its own. */
public class House extends Application {
    static int opened;

    static String shortName() {
        return getProcessName().replace("com.bareapk.", "");
    }

    static void say(String text) {
        Log.i("Floors", text);
    }

    @Override public void onCreate() {
        super.onCreate();
        say("application of " + shortName() + ", lamp " + Lamp.light());
    }
}
