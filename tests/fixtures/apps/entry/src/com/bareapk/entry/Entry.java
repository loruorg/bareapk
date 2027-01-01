package com.bareapk.entry;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;

/** Chooses the first screen, and is gone before that is there. */
public final class Entry extends Activity {
    static void say(Activity who, String when) {
        Log.i("Entry", who.getClass().getSimpleName() + " " + when + " root " + who.isTaskRoot());
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        startActivity(new Intent(this, Welcome.class));
        say(this, "starts");
        finish();
        say(this, "ends");
    }
}
