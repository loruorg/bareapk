package com.bareapk.lights;

import android.content.Intent;

/** The same in another process, whose lines have no fixed place among those of the first one. */
public class Lantern extends Lamp {
    @Override public boolean onUnbind(Intent intent) {
        return false;
    }

    @Override public void onDestroy() {}
}
