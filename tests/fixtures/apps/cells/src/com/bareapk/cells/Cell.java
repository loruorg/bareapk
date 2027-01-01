package com.bareapk.cells;

import android.Manifest;
import android.app.Application;
import android.app.Service;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.Process;
import android.os.RemoteException;
import android.util.Log;
import java.io.File;

/** Each instance of it has a process, and so a count of its own. */
public class Cell extends Service {
    private static int calls;

    /** An isolated process has a user without rights. It cannot even read the files of its app. */
    private String rights() {
        boolean isOnline = checkSelfPermission(Manifest.permission.INTERNET) == PackageManager.PERMISSION_GRANTED;
        boolean canRead = new File(getApplicationInfo().dataDir).canRead();
        return ", isolated " + Process.isIsolated() + ", may use the network " + isOnline + ", reads files " + canRead;
    }

    @Override public IBinder onBind(Intent intent) {
        return new Messenger(new Handler(Looper.getMainLooper(), message -> {
            Log.i("Cells", "call " + ++calls + " in " + Application.getProcessName() + rights());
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
