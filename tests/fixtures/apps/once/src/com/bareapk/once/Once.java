package com.bareapk.once;

import android.view.SurfaceView;
import android.view.View;

/** Draws on a surface, and can live only once in a process, so the process ends with it. */
public class Once extends Sharp {
    @Override
    String name() {
        return "once";
    }

    @Override
    View content() {
        return new SurfaceView(this);
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        System.exit(0);
    }
}
