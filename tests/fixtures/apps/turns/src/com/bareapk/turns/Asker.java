package com.bareapk.turns;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Wants an answer from an activity that the person leaves with the back key. */
public final class Asker extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        startActivityForResult(new Intent(this, Twice.class), 5);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        Say.it("asker got " + request + " " + result);
    }
}
