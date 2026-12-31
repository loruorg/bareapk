package com.bareapk.turns;

import android.app.Activity;
import android.os.Bundle;

/** Makes itself again, as apps do after a change of their settings. */
public final class Twice extends Activity {
    private boolean isSecond;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        isSecond = state != null;
        Say.it("twice onCreate " + isSecond);
        if (isSecond) {
            setResult(RESULT_OK);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (!isSecond) {
            recreate();
        }
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putBoolean("second", true);
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (focus && isSecond) {
            Say.it("twice focus");
        }
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        Say.it("twice onDestroy " + isChangingConfigurations());
    }
}
