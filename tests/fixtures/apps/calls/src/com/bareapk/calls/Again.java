package com.bareapk.calls;

import static com.bareapk.calls.Far.say;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;

/** Dies after its first start. The system starts it again, without an intent, and binds it for those who had it. */
public class Again extends Service {
    static final String OVER = "com.bareapk.calls.OVER";

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        say("again start " + (intent == null ? null : intent.getAction()) + ", flags " + flags);
        if (intent != null) {
            new Handler(Looper.getMainLooper()).postDelayed(() -> Process.killProcess(Process.myPid()), 300);
        }
        return START_STICKY;
    }

    @Override public IBinder onBind(Intent intent) {
        return new Binder();
    }

    /** Lines of two processes have no order, so the other one says it. */
    @Override public void onDestroy() {
        super.onDestroy();
        sendBroadcast(new Intent(OVER).setPackage(getPackageName()));
    }
}
