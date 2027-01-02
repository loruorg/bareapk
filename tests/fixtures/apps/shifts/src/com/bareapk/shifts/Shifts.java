package com.bareapk.shifts;

import android.app.Activity;
import android.app.Application;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.os.Bundle;
import android.util.Log;

/** The first activity. It lies below the game while the device changes. */
public class Shifts extends Activity {
    static void say(String text) {
        Log.i("Shifts", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    /** What the resources of a context say about the device. */
    static String of(Context context) {
        Configuration now = context.getResources().getConfiguration();
        boolean isNight = (now.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        return (now.orientation == Configuration.ORIENTATION_LANDSCAPE ? "wide" : "high") + (isNight ? " dark" : " light");
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        say("app " + of(this) + (state == null ? "" : " again"));
        if (state == null) startActivity(new Intent(this, Game.class));
    }
}
