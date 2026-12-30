package com.bareapk.turns;

import android.app.Activity;

/** Tells when it is seen and when it is in front. */
public class Below extends Activity {
    String name() {
        return "below";
    }

    @Override
    protected void onStart() {
        super.onStart();
        Say.it(name() + " onStart");
    }

    @Override
    protected void onResume() {
        super.onResume();
        Say.it(name() + " onResume");
    }

    @Override
    protected void onPause() {
        super.onPause();
        Say.it(name() + " onPause");
    }

    @Override
    protected void onStop() {
        super.onStop();
        Say.it(name() + " onStop");
    }
}
