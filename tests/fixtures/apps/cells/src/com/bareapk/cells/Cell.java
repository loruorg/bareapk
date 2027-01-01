package com.bareapk.cells;

import android.app.Application;
import android.app.Service;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.Process;
import android.os.RemoteException;
import android.util.Log;

/** Each instance of it has a process, and so a count of its own. */
public class Cell extends Service {
    private static int calls;

    @Override public IBinder onBind(Intent intent) {
        return new Messenger(new Handler(Looper.getMainLooper(), message -> {
            Log.i("Cells", "call " + ++calls + " in " + Application.getProcessName());
            Message answer = Message.obtain(null, 0, Process.myPid(), 0);
            try {
                message.replyTo.send(answer);
            } catch (RemoteException e) {
                throw new IllegalStateException(e);
            }
            return true;
        })).getBinder();
    }
}
