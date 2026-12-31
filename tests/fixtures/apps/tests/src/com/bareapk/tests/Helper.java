package com.bareapk.tests;

import android.app.Application;
import android.util.Log;

/** The application of the package with the tests. It exists only when the package is its own target. */
public class Helper extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Log.i("Tests", "application of " + getPackageName());
    }
}
