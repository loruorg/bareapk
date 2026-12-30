package com.bareapk.turns;

import android.app.Activity;
import android.app.LocaleManager;
import android.os.Bundle;
import android.os.LocaleList;

/** Changes the language of the app and is gone before anybody has seen it. */
public final class Doorway extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getSystemService(LocaleManager.class).setApplicationLocales(LocaleList.forLanguageTags("en-GB"));
        finish();
        Say.it("doorway ends " + isFinishing());
    }
}
