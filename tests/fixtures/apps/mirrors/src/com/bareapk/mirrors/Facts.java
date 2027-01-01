package com.bareapk.mirrors;

import android.app.ActivityManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.SensorManager;
import android.net.ConnectivityManager;
import android.os.BatteryManager;
import android.os.Build;
import android.provider.Settings;
import android.system.Os;
import android.telephony.TelephonyManager;
import android.util.DisplayMetrics;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.TimeZone;

/** What one process sees of the phone. */
final class Facts {
    private Facts() {}

    static Map<String, String> of(Context context) {
        Map<String, String> all = new LinkedHashMap<>();
        all.put("model", Build.MODEL + ", " + Build.DEVICE + ", " + Build.SOC_MODEL);
        all.put("build", Build.FINGERPRINT + ", " + Build.VERSION.SECURITY_PATCH);
        all.put("kernel", Os.uname().release + ", " + System.getProperty("os.version"));
        all.put("processor", Runtime.getRuntime().availableProcessors() + " cores, " + line("/proc/cpuinfo", "CPU part", 4)
                + ", " + line("/sys/devices/system/cpu/cpu4/cpufreq/cpuinfo_max_freq", "", 0));
        ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
        context.getSystemService(ActivityManager.class).getMemoryInfo(memory);
        all.put("memory", memory.totalMem + ", " + line("/proc/meminfo", "MemTotal", 0) + ", limit " + (Runtime.getRuntime().maxMemory() >> 20));
        DisplayMetrics screen = context.getResources().getDisplayMetrics();
        all.put("screen", screen.widthPixels + ", " + screen.densityDpi);
        all.put("region", context.getResources().getConfiguration().getLocales().toLanguageTags() + ", " + TimeZone.getDefault().getID());
        // An isolated process may ask hardly any service.
        if (!android.os.Process.isIsolated()) {
            all.put("battery", battery(context));
            TelephonyManager phone = context.getSystemService(TelephonyManager.class);
            all.put("sim", phone.getSimState() + ", " + phone.getSimOperator() + ", " + phone.getNetworkOperatorName() + ", " + phone.getSimCountryIso());
            all.put("sensors", String.valueOf(context.getSystemService(SensorManager.class).getSensorList(-1).size() > 0));
            ConnectivityManager network = context.getSystemService(ConnectivityManager.class);
            all.put("network", network.getActiveNetworkInfo().getTypeName() + ", " + network.getLinkProperties(network.getActiveNetwork()).getLinkAddresses());
            all.put("setting", Settings.Global.getString(context.getContentResolver(), "example") + ", "
                    + Settings.Global.getString(context.getContentResolver(), Settings.Global.DEVICE_NAME));
        }
        return all;
    }

    private static String battery(Context context) {
        Intent now = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        String told = now == null ? "nothing" : now.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) + " " + now.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1);
        return context.getSystemService(BatteryManager.class).getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) + ", " + told;
    }

    /** A line of a file that begins with a word, the one after some others. */
    private static String line(String path, String word, int skip) {
        try {
            return Files.readAllLines(Path.of(path)).stream().filter(line -> line.startsWith(word)).skip(skip).findFirst().orElse("nothing").replaceAll("\\s+", " ");
        } catch (IOException e) {
            return e.getClass().getSimpleName();
        }
    }
}
