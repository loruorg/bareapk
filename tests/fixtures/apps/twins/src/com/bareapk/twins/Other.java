package com.bareapk.twins;

import static com.bareapk.twins.Both.say;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;
import java.io.File;
import java.nio.file.Files;

/** Lives in a process of its own, and takes that with it. */
public class Other extends Service {
    private int round;

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        round = intent.getIntExtra("round", 0);
        boolean isOther = intent.getIntExtra("pid", 0) != Process.myPid();
        boolean isMain = Looper.myLooper() == Looper.getMainLooper() && Process.myTid() == Process.myPid();
        say("service " + round + " in " + Both.shortName() + ", count " + ++Both.count + ", other number " + isOther + ", main thread " + isMain);
        if (round == 5) {
            Process.killProcess(intent.getIntExtra("pid", 0));
            leave("end 5");
        } else if (round < 3) {
            stopSelf();
        } else {
            leave("number " + Process.myPid());
        }
        return START_NOT_STICKY;
    }

    @Override public void onDestroy() {
        say("service " + round + " ends");
        leave("end " + round);
        Process.killProcess(Process.myPid());
        say("this never comes");
    }

    private void leave(String text) {
        try {
            Files.write(new File(getFilesDir(), "note").toPath(), text.getBytes());
        } catch (Exception e) {
            say("lost " + e);
        }
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
