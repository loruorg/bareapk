package com.bareapk.misses;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;

/** Starts a service two times. Its process dies with the first start, before it comes to the second one. */
public class Misses extends Activity {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        start(1);
    }

    /** The service is at work, and its main thread does not listen. */
    @Override protected void onNewIntent(Intent intent) {
        new Handler(Looper.getMainLooper()).postDelayed(() -> start(2), 100);
    }

    private void start(int number) {
        startService(new Intent(this, Slow.class).putExtra("number", number));
    }
}
