package com.bareapk.turns;

import android.app.Activity;
import android.content.res.Configuration;
import android.os.Bundle;

/** Is made again for each change, except for a size at which it has the same resources. */
public final class Plain extends Activity {
    private int count;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        count = state == null ? 0 : state.getInt("count") + 1;
        Say.device("plain " + count, this);
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("count", count);
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        Say.it("plain onConfigurationChanged");
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        Say.it("plain onDestroy " + isChangingConfigurations());
    }

    /** The old window goes before the activity is made again. */
    @Override
    public void onDetachedFromWindow() {
        super.onDetachedFromWindow();
        Say.it("plain detached");
    }
}
