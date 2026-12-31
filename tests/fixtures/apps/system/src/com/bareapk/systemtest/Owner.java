package com.bareapk.systemtest;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** Owns the accounts of this app. The system refuses accounts of a type that no app has, and nobody asks this one to sign in. */
public final class Owner extends Service {
    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
