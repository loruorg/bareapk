package com.bareapk.stopped;

import android.app.Application;
import android.util.Log;

/** Counts what a process remembers. A phone gives the app a new process after it was stopped, so each number is 1 there. */
public class Life extends Application {
    static int applications;
    static int pages;

    @Override
    public void onCreate() {
        super.onCreate();
        applications++;
        Log.i("Stopped", "application " + applications);
    }
}
