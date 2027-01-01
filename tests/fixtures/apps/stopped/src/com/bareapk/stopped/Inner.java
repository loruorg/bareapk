package com.bareapk.stopped;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;
import android.widget.TextView;

/** A page that needs what the first page of the app has made in the same process. */
public class Inner extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Log.i("Stopped", "inner page after " + Life.pages);
        if (Life.pages == 0) {
            throw new IllegalStateException("there was no first page");
        }
        TextView text = new TextView(this);
        text.setText("Inner");
        setContentView(text);
    }

    @Override
    public boolean onKeyDown(int code, KeyEvent event) {
        Log.i("Stopped", "inner key " + code);
        return true;
    }
}
