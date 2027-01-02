package com.bareapk.front;

import android.app.Activity;

/** A screen with a task of its own. The icon of the app does not lead to it. */
public class Night extends Activity {
    @Override
    protected void onResume() {
        super.onResume();
        Front.log("night resume");
    }

    @Override
    protected void onStop() {
        super.onStop();
        Front.log("night stop");
    }
}
