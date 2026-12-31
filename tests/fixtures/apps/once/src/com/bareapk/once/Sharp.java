package com.bareapk.once;

import android.app.Activity;
import android.content.res.Configuration;
import android.os.Bundle;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.View;

/** Takes another density by itself. */
public class Sharp extends Activity {
    String name() {
        return "sharp";
    }

    View content() {
        return new View(this);
    }

    final void say(String text) {
        Log.i("Once", name() + " " + text);
    }

    /** What the activity knows about its screen. */
    private void sayScreen(String what) {
        Configuration c = getResources().getConfiguration();
        DisplayMetrics metrics = new DisplayMetrics();
        getDisplay().getRealMetrics(metrics);
        say(what + " " + metrics.widthPixels + "x" + metrics.heightPixels + " " + c.densityDpi + " "
                + c.smallestScreenWidthDp + " " + getString(R.string.kind));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(content());
        sayScreen("onCreate");
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        sayScreen("changed");
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        say("onDestroy");
    }
}
