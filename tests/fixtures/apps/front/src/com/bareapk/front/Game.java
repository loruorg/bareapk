package com.bareapk.front;

import android.app.Activity;

/** What a person comes back to. */
public class Game extends Activity {
    private void log(String text) {
        Front.log("game " + getIntent().getIntExtra("number", 0) + " " + text);
    }

    @Override
    protected void onResume() {
        super.onResume();
        log("resume");
    }

    @Override
    protected void onStop() {
        super.onStop();
        log("stop");
    }
}
