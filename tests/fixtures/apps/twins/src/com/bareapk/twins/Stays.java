package com.bareapk.twins;

import static com.bareapk.twins.Both.say;

import android.app.AppOpsManager;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.Process;
import android.provider.Settings;

/** Watches the device from a process of its own, and changes it from there. */
public class Stays extends Service {
    @Override public void onCreate() {
        Watcher.watch(this, "from_shell", "stays", () -> {});
        AppOpsManager operations = getSystemService(AppOpsManager.class);
        operations.startWatchingMode(AppOpsManager.OPSTR_PICTURE_IN_PICTURE, getPackageName(), (operation, name) -> {
            int mode = operations.unsafeCheckOpNoThrow(operation, Process.myUid(), name);
            say("stays may " + (mode == AppOpsManager.MODE_ALLOWED));
        });
    }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        if ("write".equals(intent.getAction())) {
            say("stays writes");
            Settings.Global.putInt(getContentResolver(), "from_stays", 7);
            stopSelf();
        } else {
            say("stays is ready");
        }
        return START_NOT_STICKY;
    }

    @Override public void onDestroy() {
        Process.killProcess(Process.myPid());
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
