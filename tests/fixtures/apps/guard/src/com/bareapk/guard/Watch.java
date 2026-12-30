package com.bareapk.guard;

import android.app.Notification;
import android.app.Service;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;

/** Goes to the foreground and leaves it in each way. */
public class Watch extends Service {
    private final Handler handler = new Handler();
    private int step;

    private void show(int id) {
        Notification.Builder builder = new Notification.Builder(this, "watch");
        startForeground(id, builder.setSmallIcon(android.R.drawable.ic_menu_view).setContentTitle("No " + id).build());
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        next();
        return START_NOT_STICKY;
    }

    private void next() {
        String name;
        switch (++step) {
            case 1: name = "first"; show(1); break;
            case 2: name = "other"; show(2); break;
            case 3: name = "detached"; stopForeground(STOP_FOREGROUND_DETACH); break;
            case 4: name = "again"; show(3); break;
            case 5: name = "kept"; stopForeground(false); break;
            case 6: name = "back"; show(3); break;
            case 7: name = "removed"; stopForeground(true); break;
            case 8: name = "last"; show(4); break;
            default: stopSelf(); return;
        }
        // The list of a phone is ready a moment later.
        handler.postDelayed(() -> {
            Guard.list(this, name);
            next();
        }, 300);
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        Guard.open.serviceHasEnded();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
