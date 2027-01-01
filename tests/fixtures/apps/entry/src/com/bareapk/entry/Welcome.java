package com.bareapk.entry;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Ends when it is not the first screen of its task, as apps do that want only one of it. */
public final class Welcome extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Entry.say(this, "starts");
        if (!isTaskRoot()) finish();
    }

    @Override
    protected void onPostResume() {
        super.onPostResume();
        Entry.say(this, "is there");
        if (getIntent().getBooleanExtra("once", false)) return;
        getIntent().putExtra("once", true);
        startActivity(new Intent(this, Above.class));
    }
}
