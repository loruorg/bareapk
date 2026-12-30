package com.bareapk.turns;

import android.app.Activity;
import android.content.res.Configuration;
import android.os.Bundle;
import android.view.MotionEvent;

/** Takes each change by itself. */
public final class Handles extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Say.device("handles " + getIntent().getStringExtra("text"), this);
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        Say.device("handles changed", this);
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (focus) {
            Say.it("handles focus");
        }
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        Say.it("handles touch " + MotionEvent.actionToString(event.getAction()) + " " + event.getX() + " "
                + event.getRawY());
        return true;
    }

    @Override
    public void onBackPressed() {
        Say.it("handles back");
        super.onBackPressed();
    }
}
