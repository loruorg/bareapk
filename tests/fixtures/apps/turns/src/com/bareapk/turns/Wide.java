package com.bareapk.turns;

import android.app.Activity;
import android.os.Bundle;

/** Wants a wide screen while it is there. */
public final class Wide extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Say.device("wide", this);
    }

    @Override
    protected void onResume() {
        super.onResume();
        getWindow().getDecorView().post(this::finish);
    }
}
