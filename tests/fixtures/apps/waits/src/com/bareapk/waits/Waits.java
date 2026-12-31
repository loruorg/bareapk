package com.bareapk.waits;

import android.app.Activity;
import android.os.Bundle;
import android.widget.ProgressBar;

/** Shows the loading circle of the platform and does nothing else, as an app that waits for a server. */
public class Waits extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new ProgressBar(this));
    }
}
