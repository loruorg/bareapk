package com.bareapk.entry;

import android.app.Activity;
import android.os.Bundle;

/** A screen over the first one. */
public final class Above extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Entry.say(this, "starts");
        finish();
    }
}
