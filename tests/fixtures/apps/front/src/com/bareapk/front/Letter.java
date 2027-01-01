package com.bareapk.front;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** A receiver that wants a process of its own. */
public class Letter extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Front.log("Letter");
    }
}
