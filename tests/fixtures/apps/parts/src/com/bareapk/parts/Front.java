package com.bareapk.parts;

import android.app.Notification;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** Runs in the foreground, so its notification stays as long as it does. */
public final class Front extends Service {
    static final int ID = 7;

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        startForeground(ID, new Notification.Builder(this, "news")
                .setSmallIcon(android.R.drawable.ic_dialog_info).setContentTitle("Front")
                .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE).build());
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
