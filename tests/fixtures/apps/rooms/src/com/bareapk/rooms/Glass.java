package com.bareapk.rooms;

import static com.bareapk.rooms.House.say;

import android.app.Activity;
import android.graphics.Color;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.TextView;

/** Shows the window of the other process behind its own text. */
public class Glass extends Activity {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView view = new TextView(this);
        view.setText("glass");
        view.setTextColor(Color.RED);
        view.setGravity(Gravity.CENTER);
        setContentView(view);
    }

    @Override public void onWindowFocusChanged(boolean has) {
        if (has) say("glass is ready in " + House.shortName());
    }
}
