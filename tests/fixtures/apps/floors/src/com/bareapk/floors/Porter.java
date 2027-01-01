package com.bareapk.floors;

import static com.bareapk.floors.House.say;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Parcel;
import android.os.RemoteException;

/** Works in the first process, and lets that one crash when somebody asks for it. */
public class Porter extends Service {
    static final int CRASH = IBinder.FIRST_CALL_TRANSACTION;
    private final Handler handler = new Handler(Looper.getMainLooper());

    private final Binder binder = new Binder() {
        @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != CRASH) return super.onTransact(code, data, reply, flags);
            handler.post(Porter.this::crash);
            return true;
        }
    };

    @Override public void onCreate() {
        super.onCreate();
        say("porter in " + House.shortName() + ", halls " + House.opened);
    }

    @Override public IBinder onBind(Intent intent) {
        return binder;
    }

    private void crash() {
        if (Hall.hasStopped) throw new IllegalStateException("on purpose");
        handler.postDelayed(this::crash, 20);
    }
}
