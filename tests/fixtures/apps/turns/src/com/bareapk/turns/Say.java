package com.bareapk.turns;

import android.app.Activity;
import android.content.res.Configuration;
import android.util.Log;

final class Say {
    static void it(String text) {
        Log.i("Turns", text);
    }

    /** What an activity knows about its device. */
    static void device(String who, Activity activity) {
        Configuration c = activity.getResources().getConfiguration();
        boolean night = (c.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        it(who + " " + c.screenWidthDp + "x" + c.screenHeightDp
                + (c.orientation == Configuration.ORIENTATION_LANDSCAPE ? " landscape" : " portrait")
                + (night ? " night " : " day ") + c.getLocales().toLanguageTags() + " "
                + activity.getString(R.string.name) + " " + activity.getDisplay().getRotation());
    }
}
