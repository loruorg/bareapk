package com.bareapk.parts;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;

public final class Counter extends Service {
    final class Local extends Binder {
        int next() {
            return ++count;
        }
    }

    private int count;

    @Override
    public void onCreate() {
        super.onCreate();
        Say.it("service onCreate");
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        Say.it("service onStartCommand " + startId + " " + intent.getStringExtra("text"));
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        Say.it("service onBind");
        return new Local();
    }

    @Override
    public boolean onUnbind(Intent intent) {
        Say.it("service onUnbind");
        return true;
    }

    @Override
    public void onRebind(Intent intent) {
        Say.it("service onRebind");
    }

    @Override
    public void onDestroy() {
        Say.it("service onDestroy");
        super.onDestroy();
    }
}
