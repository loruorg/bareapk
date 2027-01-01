package com.bareapk.lights;

import android.app.Application;
import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.util.Log;

/** Tells in which process it is. */
public class Lamp extends Service {
    @Override public IBinder onBind(Intent intent) {
        return new Binder() {
            @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
                reply.writeString(Application.getProcessName());
                return true;
            }
        };
    }

    @Override public boolean onUnbind(Intent intent) {
        Log.i("Lights", "nobody holds " + getClass().getSimpleName());
        return false;
    }

    @Override public void onDestroy() {
        Log.i("Lights", getClass().getSimpleName() + " ends");
    }
}
