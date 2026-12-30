package com.bareapk.parts;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Starts itself again, which gives it a new intent and no second activity. */
public final class Single extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Say.it("single onCreate");
    }

    @Override
    protected void onResume() {
        super.onResume();
        Say.it("single onResume");
        if (getIntent().getBooleanExtra("again", false)) {
            finish();
        } else {
            startActivity(new Intent(this, Single.class).putExtra("again", true));
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        Say.it("single onNewIntent");
    }
}
