package com.bareapk.floors;

import static com.bareapk.floors.House.say;

import android.app.Activity;
import android.os.Bundle;
import android.widget.TextView;

/** Needs the process of the hall, and not the hall. */
public class Cellar extends Activity {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView view = new TextView(this);
        view.setText("the cellar");
        setContentView(view);
    }

    @Override public void onWindowFocusChanged(boolean has) {
        if (has) say("cellar in " + House.shortName() + ", halls " + House.opened + ", task root " + isTaskRoot());
    }
}
