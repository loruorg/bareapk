package com.bareapk.hours;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.SystemClock;

/** Compares its time since the start of the phone with that of the process that has called it. */
public class Beside extends Service {
    private static boolean isSoonAfter(long then, long now) {
        return now >= then && now < then + 60_000;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int number) {
        Hours.say(", on as long " + isSoonAfter(intent.getLongExtra("elapsed", 0), SystemClock.elapsedRealtime()) + " "
                + isSoonAfter(intent.getLongExtra("up", 0), SystemClock.uptimeMillis()));
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
