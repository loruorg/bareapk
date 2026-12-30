package com.bareapk.again;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;

/** Starts itself again through an activity in another process, as apps do after their settings have changed. */
public class Again extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        SharedPreferences kept = getPreferences(MODE_PRIVATE);
        if (kept.getBoolean("done", false)) {
            Log.i("Again", "after the update");
            return;
        }
        int turn = getIntent().getIntExtra("turn", 0);
        Log.i("Again", "turn " + turn + " " + getIntent().getStringExtra("text"));
        if (turn < 2) {
            Intent next = new Intent(this, Again.class).putExtra("turn", turn + 1).putExtra("text", "t" + turn)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK);
            startActivity(new Intent(this, Other.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    .putExtra("next", next).putExtra("pid", Process.myPid()));
            if (turn == 1) {
                Runtime.getRuntime().exit(0);
            }
        } else {
            kept.edit().putBoolean("done", true).commit();
        }
    }
}
