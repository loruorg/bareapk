package com.bareapk.misses;

import android.app.Application;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.Process;
import android.os.SystemClock;
import android.util.Log;

/** Works for a while on its main thread and dies there. The system gives it both starts again. */
public class Slow extends Service {
    @Override public int onStartCommand(Intent intent, int flags, int id) {
        int number = intent.getIntExtra("number", 0);
        boolean isAgain = (flags & START_FLAG_RETRY) != 0;
        Log.i("Misses", "start " + number + (isAgain ? " again" : "") + ", in " + Application.getProcessName());
        if (number == 1 && !isAgain) {
            startActivity(new Intent(this, Misses.class)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP));
            SystemClock.sleep(1000);
            Process.killProcess(Process.myPid());
        }
        return START_NOT_STICKY;
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
