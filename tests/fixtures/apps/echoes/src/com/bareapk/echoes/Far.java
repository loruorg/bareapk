package com.bareapk.echoes;

import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;

/** Adds a receiver in its own process, and tells the app. */
public class Far extends Service {
    @Override public int onStartCommand(Intent intent, int flags, int id) {
        if (intent.getBooleanExtra("end", false)) {
            // After the end of this start, so that the system does not repeat it.
            new Handler(Looper.getMainLooper()).post(() -> Process.killProcess(Process.myPid()));
            return START_NOT_STICKY;
        }
        IntentFilter filter = new IntentFilter(Ear.CALL);
        filter.setPriority(10);
        registerReceiver(new Ear("far"), filter, Context.RECEIVER_NOT_EXPORTED);
        sendBroadcast(new Intent(Ear.READY).setPackage(getPackageName()).putExtra("what", "far is ready"));
        return START_NOT_STICKY;
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
