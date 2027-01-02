package com.bareapk.stopped;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;
import android.widget.Toast;

/** Hears nothing while the app is stopped. A toast of it can be on the screen for longer than the app lives. */
public class Hears extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Log.i("Stopped", "heard " + intent.getAction());
        if ("toast".equals(intent.getAction())) {
            Toast.makeText(context, "Stopped", Toast.LENGTH_SHORT).show();
        }
        if (isOrderedBroadcast()) {
            setResult(7, "from the app", null);
        }
    }
}
