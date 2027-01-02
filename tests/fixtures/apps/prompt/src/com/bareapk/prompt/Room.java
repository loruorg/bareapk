package com.bareapk.prompt;

import android.app.Service;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.RemoteException;
import android.util.Log;
import java.io.IOException;

/** Starts a shell in a process of its own, which then ends without closing anything. */
public final class Room extends Service {
    private ParcelFileDescriptor master;

    private boolean begin(Message message) {
        try {
            master = Prompt.terminal();
            int shell = Prompt.start(master.getFd(), getFilesDir().getPath());
            // Where an app has one process for all, only the screen goes.
            boolean isApart = Process.myPid() != message.arg1;
            if (!isApart) {
                master.close();
                Prompt.end(shell);
            }
            message.replyTo.send(Message.obtain(null, 0, shell, isApart ? 1 : 0));
            if (isApart) Process.killProcess(Process.myPid());
        } catch (IOException | RemoteException e) {
            Log.i("Prompt", "failed " + e);
        }
        return true;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return new Messenger(new Handler(Looper.getMainLooper(), this::begin)).getBinder();
    }
}
