package com.bareapk.last;

import android.app.Activity;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

/** Crashes on its main thread, and hears of it before the system ends the process. Libraries that report crashes do so. */
public final class Last extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Thread.UncaughtExceptionHandler system = Thread.getDefaultUncaughtExceptionHandler();
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> {
            Log.i("Last", "crash of " + thread.getName() + ": " + error + ", system " + (system != null));
            system.uncaughtException(thread, error);
            Log.i("Last", "still there");
        });
        new Handler(Looper.getMainLooper()).post(() -> {
            throw new IllegalStateException("last words");
        });
        Log.i("Last", "created");
    }
}
