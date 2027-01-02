package com.bareapk.asks;

import android.app.Notification;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;
import android.util.Log;

/** A person lets it see all notifications, in the settings. */
public final class Hears extends NotificationListenerService {
    @Override
    public void onListenerConnected() {
        Log.i("Asks", "the listener is there");
    }

    @Override
    public void onNotificationPosted(StatusBarNotification one) {
        Log.i("Asks", "heard " + one.getNotification().extras.getString(Notification.EXTRA_TITLE));
    }
}
