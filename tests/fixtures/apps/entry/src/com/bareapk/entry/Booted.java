package com.bareapk.entry;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Process;
import android.util.Log;

/** Ends a process that the start of the device has made, as keyboards do that nobody has chosen. */
public final class Booted extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Log.i("Entry", "the device has started");
        Process.killProcess(Process.myPid());
    }
}
