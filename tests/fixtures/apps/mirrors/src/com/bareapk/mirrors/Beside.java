package com.bareapk.mirrors;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;

/** Gives the facts of its process. */
public class Beside extends Service {
    @Override public IBinder onBind(Intent intent) {
        return new Binder() {
            @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
                reply.writeMap(Facts.of(Beside.this));
                return true;
            }
        };
    }
}
