package com.bareapk.systemtest;

import android.app.Activity;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

/** Comes no sooner than on a phone, so that work of other threads that began before it can end. */
public class Second extends Activity {
    static long wished;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Log.i("Screens", "way " + (SystemClock.uptimeMillis() - wished >= 10));
        finish();
    }
}
