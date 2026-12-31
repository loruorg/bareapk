package com.bareapk.front;

import android.app.Activity;

/** A screen that does not stay when a person opens the app again. */
public class Score extends Activity {
    @Override
    protected void onResume() {
        super.onResume();
        Front.log("score resume");
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        Front.log("score end");
    }
}
