package com.bareapk.shifts;

import android.app.Service;
import android.content.Intent;
import android.content.res.Configuration;
import android.os.IBinder;

/** A process without an activity. It hears of the changes all the same. */
public class Quiet extends Service {
    private int changes;

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        Shifts.say("service " + Shifts.of(this) + ", changes " + changes);
        return START_NOT_STICKY;
    }

    @Override public void onConfigurationChanged(Configuration now) {
        changes++;
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
