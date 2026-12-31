package com.bareapk.systemtest;

import android.service.notification.NotificationListenerService;
import android.util.Log;

/** Reads notifications, once somebody has allowed it. */
public class Reader extends NotificationListenerService {
    @Override
    public void onListenerConnected() {
        Log.i("Screens", "reader on");
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        Log.i("Screens", "reader off");
    }
}
