package com.bareapk.guard;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.util.Arrays;

/** Starts a service that shows notifications, and looks at what is left when it has ended. */
public class Guard extends Activity {
    static Guard open;

    /** Logs the numbers of the notifications, with a star for those of a service in the foreground. */
    static void list(Context context, String when) {
        StatusBarNotification[] all = context.getSystemService(NotificationManager.class).getActiveNotifications();
        Arrays.sort(all, (a, b) -> a.getId() - b.getId());
        StringBuilder text = new StringBuilder(when);
        for (StatusBarNotification one : all) {
            boolean isOfService = (one.getNotification().flags & Notification.FLAG_FOREGROUND_SERVICE) != 0;
            text.append(' ').append(one.getId()).append(isOfService ? "*" : "");
        }
        Log.i("Guard", text.toString());
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        open = this;
        NotificationChannel channel = new NotificationChannel("watch", "Watch", NotificationManager.IMPORTANCE_LOW);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        startForegroundService(new Intent(this, Watch.class));
    }

    void serviceHasEnded() {
        new Handler().postDelayed(() -> {
            list(this, "ended");
            getSystemService(NotificationManager.class).cancelAll();
            finish();
        }, 300);
    }
}
