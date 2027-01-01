package com.bareapk.apart;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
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
        return START_NOT_STICKY;
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
