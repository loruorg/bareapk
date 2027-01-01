package com.bareapk.stopped;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

/** Counts its starts in a file, which stays when the app is stopped and goes when its data is cleared. */
public class Page extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        SharedPreferences file = getPreferences(MODE_PRIVATE);
        int starts = file.getInt("starts", 0) + 1;
        file.edit().putInt("starts", starts).commit();
        Life.pages++;
        TextView text = new TextView(this);
        text.setText("Start " + starts);
        setContentView(text);
        startService(new Intent(this, Works.class));
        Log.i("Stopped", "page " + Life.pages + " start " + starts + " state " + (state != null));
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        // Somebody who stops an app does not ask it.
        Log.i("Stopped", "the page hears of its end");
    }
}
