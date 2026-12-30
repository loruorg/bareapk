package com.bareapk.night;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Bundle;
import android.os.PowerManager;
import android.util.Log;

/** Hears that the screen goes off and on. The second time it lights a lamp. */
public class Night extends Activity {
    private int nights;
    private final BroadcastReceiver screen = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            String action = intent.getAction();
            log(action.substring(action.lastIndexOf('.') + 1) + " " + isOn(context));
            if (action.equals(Intent.ACTION_SCREEN_OFF) && ++nights == 2) {
                startActivity(new Intent(context, Lamp.class));
            }
        }
    };

    static void log(String text) {
        Log.i("Night", text);
    }

    /** What the device says about its screen: 1 is off, and 2 is on. */
    static String isOn(Context context) {
        return context.getSystemService(PowerManager.class).isInteractive() + " " + context.getDisplay().getState();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        IntentFilter filter = new IntentFilter(Intent.ACTION_SCREEN_OFF);
        filter.addAction(Intent.ACTION_SCREEN_ON);
        filter.addAction(Intent.ACTION_USER_PRESENT);
        registerReceiver(screen, filter);
    }

    @Override
    protected void onResume() {
        super.onResume();
        log("resume " + isOn(this));
    }

    @Override
    protected void onStop() {
        super.onStop();
        log("stop");
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        unregisterReceiver(screen);
    }
}
