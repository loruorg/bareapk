package com.bareapk.stopped;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** Runs until somebody stops the app. */
public class Works extends Service {
    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
