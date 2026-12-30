package com.bareapk.turns;

import android.app.Activity;
import android.app.UiModeManager;
import android.os.Bundle;

/** Changes the theme of the app and is gone before anybody has seen it. */
public final class Doorway extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getSystemService(UiModeManager.class).setApplicationNightMode(UiModeManager.MODE_NIGHT_NO);
        finish();
        Say.it("doorway ends " + isFinishing());
    }
}
