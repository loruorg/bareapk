package com.bareapk.hours;

import android.app.Activity;
import android.app.Application;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

/** Somebody sets the clock of a phone that has been on since 2015, and other processes begin after that. */
public class Hours extends Activity {
    private static final long STARTED = 1_420_070_400_000L;

    /** By how many hours somebody has moved the clock since the start of the phone, by both clocks for that. */
    static void say(String more) {
        long began = System.currentTimeMillis() - STARTED;
        Log.i("Hours", Application.getProcessName() + " " + hours(began - SystemClock.elapsedRealtime()) + " "
                + hours(began - SystemClock.uptimeMillis()) + more);
    }

    private static long hours(long millis) {
        return Math.round(millis / 3_600_000.0);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        say("");
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                say("");
                startService(new Intent(context, Beside.class).putExtra("elapsed", SystemClock.elapsedRealtime())
                        .putExtra("up", SystemClock.uptimeMillis()));
            }
        }, new IntentFilter(Intent.ACTION_TIME_CHANGED));
    }
}
