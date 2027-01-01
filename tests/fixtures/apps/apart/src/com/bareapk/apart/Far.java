package com.bareapk.apart;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import java.io.File;
import java.io.IOException;

/** Lives in a process of its own. The system gives it an intent again when it has crashed with it. */
public class Far extends Service {
    @Override public int onStartCommand(Intent intent, int flags, int id) {
        int round = intent.getIntExtra("round", 0);
        boolean isAgain = (flags & START_FLAG_RETRY) != 0;
        Code.say("service " + round + (isAgain ? " again" : "") + " in " + android.app.Application.getProcessName());
        try {
            new File(getFilesDir(), "round" + (isAgain ? "Again" : round)).createNewFile();
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
        if (round == 2 && !isAgain) Code.fall();
        // The system gives an intent again whose work did not come to its end.
        if (round > 2) new Handler(Looper.getMainLooper()).post(() -> leave(round));
        return START_NOT_STICKY;
    }

    /** Ends the process in machine code, then in Java code. No thread of it sees that. */
    private void leave(int round) {
        for (int n = 0; n < 4; n++) {
            new Thread(() -> {
                try {
                    Code.rest();
                } finally {
                    Code.say("a thread comes back");
                }
            }).start();
        }
        SystemClock.sleep(50);
        try {
            if (round == 3) Code.leave();
            System.exit(0);
        } finally {
            Code.say("the service comes back");
        }
    }

    @Override public IBinder onBind(Intent intent) {
        return new Binder();
    }
}
