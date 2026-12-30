package com.bareapk.night;

import android.app.Activity;
import android.os.Bundle;

/** Turns the screen on by itself. */
public class Lamp extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setShowWhenLocked(true);
        setTurnScreenOn(true);
    }

    @Override
    protected void onResume() {
        super.onResume();
        Night.log("lamp " + Night.isOn(this));
    }
}
