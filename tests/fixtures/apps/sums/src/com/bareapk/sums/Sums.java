package com.bareapk.sums;

import android.app.Activity;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.util.Log;

/** Has machine code that draws nothing, as most apps with a library, and asks for Vulkan, as some of these libraries do. */
public class Sums extends Activity {
    static {
        System.loadLibrary("sums");
    }

    private static native int add(int a, int b);

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        boolean has = getPackageManager().hasSystemFeature(PackageManager.FEATURE_VULKAN_HARDWARE_VERSION);
        Log.i("Sums", "sum " + add(2, 3) + ", Vulkan " + has);
    }
}
