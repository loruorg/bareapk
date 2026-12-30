package com.bareapk.parts;

import android.app.Notification;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.service.notification.StatusBarNotification;
import java.util.TreeSet;

/** A service that a person sees by its notification. */
public final class Front extends Service {
    static Runnable whenDone;

    private String shown() {
        try {
            // A phone shows them on another thread.
            Thread.sleep(300);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        TreeSet<String> all = new TreeSet<>();
        for (StatusBarNotification n : getSystemService(NotificationManager.class).getActiveNotifications()) {
            all.add(n.getId() + " " + ((n.getNotification().flags & Notification.FLAG_FOREGROUND_SERVICE) != 0));
        }
        return all.toString();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        Notification notification = new Notification.Builder(this, "news")
                .setSmallIcon(android.R.drawable.ic_dialog_info).setContentTitle("Plays").build();
        startForeground(7, notification);
        Say.it("in front " + shown());
        stopForeground(STOP_FOREGROUND_DETACH);
        Say.it("detached " + shown());
        startForeground(8, notification);
        Say.it("in front again " + shown());
        stopSelf();
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        Say.it("gone " + shown());
        whenDone.run();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
