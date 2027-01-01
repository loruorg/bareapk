package com.bareapk.stopped;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;

/** Hears nothing while the app is stopped. */
public class Hears extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Log.i("Stopped", "heard " + intent.getAction());
        if (isOrderedBroadcast()) {
            setResult(7, "from the app", null);
        }
    }
}
