package com.bareapk.twins;

import android.content.Context;
import android.database.ContentObserver;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;

/** Says each new value of a setting. */
final class Watcher {
    private Watcher() {}

    static void watch(Context context, String name, String who, Runnable then) {
        ContentObserver observer = new ContentObserver(new Handler(Looper.getMainLooper())) {
            @Override public void onChange(boolean own) {
                Both.say(who + " sees " + Settings.Global.getString(context.getContentResolver(), name));
                then.run();
            }
        };
        context.getContentResolver().registerContentObserver(Settings.Global.getUriFor(name), false, observer);
    }
}
