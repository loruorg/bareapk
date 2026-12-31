package com.bareapk.answers;

import android.app.Notification;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** Work that a person sees in a notification. */
public final class Copy extends Service {
    @Override
    public int onStartCommand(Intent intent, int flags, int number) {
        Answers.say("kind before " + getForegroundServiceType());
        startForeground(1, new Notification.Builder(this, "talk").setSmallIcon(android.R.drawable.ic_dialog_info).build());
        Answers.say("kind " + getForegroundServiceType());
        stopSelf();
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
