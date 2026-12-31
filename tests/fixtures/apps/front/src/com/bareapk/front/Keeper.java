package com.bareapk.front;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** A service that wants a process of its own. */
public class Keeper extends Service {
    @Override
    public int onStartCommand(Intent intent, int flags, int number) {
        Front.log(getClass().getSimpleName() + " " + number);
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
