package com.bareapk.hello;

import android.app.Application;
import android.util.Log;

public class App extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Log.i("Hello", "App.onCreate " + getPackageName());
    }
}
