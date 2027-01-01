package com.bareapk.cells;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;

/** A service like most others, which has no instances. */
public class Near extends Service {
    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
