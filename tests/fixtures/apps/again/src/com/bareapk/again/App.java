package com.bareapk.again;

import android.app.Application;
import android.util.Log;

/** Says for which process it was made. */
public class App extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Log.i("Again", "process " + getProcessName());
    }
}
