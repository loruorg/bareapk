package com.bareapk.again;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;

/** Ends the first process and starts it again. */
public class Other extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Process.killProcess(getIntent().getIntExtra("pid", -1));
        Log.i("Again", "other");
        startActivity(getIntent().getParcelableExtra("next", Intent.class));
        finish();
        Runtime.getRuntime().exit(0);
    }
}
