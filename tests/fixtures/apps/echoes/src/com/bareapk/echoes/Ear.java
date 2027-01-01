package com.bareapk.echoes;

import android.app.Application;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.util.Log;

/** Says what it hears and where, and adds its name to the result of an ordered broadcast. */
public class Ear extends BroadcastReceiver {
    static final String CALL = "com.bareapk.echoes.CALL";
    static final String READY = "com.bareapk.echoes.READY";

    private final String name;

    Ear(String name) {
        this.name = name;
    }

    static void say(String text) {
        Log.i("Echoes", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    @Override public void onReceive(Context context, Intent intent) {
        String what = intent.getStringExtra("what");
        say(name + " hears " + what);
        if ("die".equals(what) && name.equals("third")) android.os.Process.killProcess(android.os.Process.myPid());
        if (isOrderedBroadcast()) setResultData(getResultData() + " " + name);
    }
}
