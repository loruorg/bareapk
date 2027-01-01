package com.bareapk.shifts;

import android.app.Activity;
import android.content.Intent;
import android.content.res.Configuration;
import android.hardware.display.DisplayManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;

/** An activity in a process of its own. It takes a turn of the screen itself, and is made again for another theme. */
public class Game extends Activity implements DisplayManager.DisplayListener {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private int turn = -1;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        Shifts.say("game " + Shifts.of(this) + ", process " + Shifts.of(getApplicationContext())
                + (state == null ? "" : ", again with " + state.getString("kept")));
        getSystemService(DisplayManager.class).registerDisplayListener(this, handler);
        turn = getDisplay().getRotation();
        if (state == null) startService(new Intent(this, Quiet.class));
    }

    @Override public void onConfigurationChanged(Configuration now) {
        super.onConfigurationChanged(now);
        Shifts.say("game changes to " + Shifts.of(this) + ", process " + Shifts.of(getApplicationContext()));
    }

    /** The screen has another size or rotation. That comes more than once for one turn. */
    @Override public void onDisplayChanged(int id) {
        if (getDisplay() == null || getDisplay().getRotation() == turn) return;
        turn = getDisplay().getRotation();
        // After the change of the activity, which has a way of its own.
        handler.postDelayed(() -> {
            Shifts.say("screen has turned");
            startService(new Intent(this, Quiet.class));
        }, 300);
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putString("kept", "a level");
    }

    @Override protected void onDestroy() {
        getSystemService(DisplayManager.class).unregisterDisplayListener(this);
        super.onDestroy();
    }

    @Override public void onDisplayAdded(int id) {}

    @Override public void onDisplayRemoved(int id) {}
}
