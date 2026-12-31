package com.bareapk.shortcuts;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;

/** What the shortcuts open. */
public class Note extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Log.i("Shortcuts", "note " + getIntent().getAction() + " " + getIntent().getStringExtra("color"));
    }
}
