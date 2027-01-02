package com.bareapk.phones;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.res.Configuration;
import android.database.ContentObserver;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Process;
import android.os.StatFs;
import android.provider.MediaStore;
import android.provider.Settings;
import android.text.format.DateFormat;
import android.util.Log;
import dalvik.system.DexFile;
import dalvik.system.PathClassLoader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.TimeZone;
import java.util.zip.ZipFile;

/** What an app sees of its phone, and what it hears when that changes. */
public class Phones extends Activity {
    private static void say(String text) {
        Log.i("Phones", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        say(Build.BRAND + ", " + Build.MANUFACTURER + ", " + Build.MODEL + ", " + Build.DEVICE + ", " + Build.PRODUCT + ", " + Build.HARDWARE + ", " + Build.SOC_MODEL);
        say(Build.FINGERPRINT);
        say(Build.ID + ", " + Build.DISPLAY + ", " + Build.VERSION.INCREMENTAL + ", " + Build.VERSION.SECURITY_PATCH + ", " + Build.TIME + ", " + Build.TYPE);
        say(String.join(" ", Build.SUPPORTED_ABIS) + ", " + Build.getFingerprintedPartitions().stream().filter(part -> part.getFingerprint().equals(Build.FINGERPRINT)).count() + " partitions agree");
        say(System.getProperty("http.agent"));
        say("kernel " + System.getProperty("os.version") + ", cores " + Runtime.getRuntime().availableProcessors() + ", fastest " + text("/sys/devices/system/cpu/cpu2/cpufreq/cpuinfo_max_freq"));
        ActivityManager activities = getSystemService(ActivityManager.class);
        ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
        activities.getMemoryInfo(memory);
        say("memory " + memory.totalMem + ", heap " + activities.getMemoryClass() + " " + activities.getLargeMemoryClass() + ", limit " + (Runtime.getRuntime().maxMemory() >> 20) + ", small " + activities.isLowRamDevice());
        StatFs disk = new StatFs(getDataDir().getPath());
        say("disk " + disk.getTotalBytes() + ", free " + disk.getAvailableBytes());
        String id = Settings.Secure.getString(getContentResolver(), Settings.Secure.ANDROID_ID);
        say("name " + Settings.Global.getString(getContentResolver(), Settings.Global.DEVICE_NAME) + ", own number " + (id.length() == 16 && !id.equals("0123456789abcdef")) + ", example " + example());
        say(language(getResources().getConfiguration()) + ", " + TimeZone.getDefault().getID() + ", 24 hours " + DateFormat.is24HourFormat(this));
        say("battery " + capacity());
        say("process " + text("/proc/self/comm") + ", " + text("/proc/self/attr/current") + ", keyboard " + Settings.Secure.getString(getContentResolver(), Settings.Secure.DEFAULT_INPUT_METHOD));
        Intent home = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME);
        say("home " + getPackageManager().resolveActivity(home, 0).activityInfo.name + ", only own lines in the log " + !log().contains("BareAPK"));
        say("sensor " + text("/sys/class/thermal/thermal_zone0/temp") + ", load " + new File("/proc/loadavg").exists());
        say("threads " + threads());
        say("jars " + jars());
        say("photos " + photos());
        listen();
    }

    /** If the kernel lists a thread of the app while it runs and not afterwards, all that a phone starts, and none of another kind. */
    private static String threads() {
        List<String> seen = new ArrayList<>();
        Thread own = new Thread(() -> seen.addAll(names()), "org.example.worker");
        own.start();
        try {
            own.join();
            for (int i = 0; i < 500 && names().contains(".example.worker"); i++) Thread.sleep(10);
        } catch (InterruptedException e) {
            return e.toString();
        }
        List<String> now = names();
        List<String> usual = List.of("bareapk.phones", "Signal Catcher", "perfetto_hprof_", "Jit thread pool", "HeapTaskDaemon", "ReferenceQueueD", "FinalizerDaemon", "FinalizerWatchd", "Profile Saver");
        long binders = now.stream().filter(name -> name.startsWith("binder:" + Process.myPid() + "_")).count();
        boolean others = now.contains("vsync") || now.contains("natives") || now.contains("disk");
        return "own " + seen.contains(".example.worker") + " " + now.contains(".example.worker") + ", usual " + now.containsAll(usual) + ", binders " + (binders >= 3) + ", others " + others;
    }

    /** If all parts of the class path are there, and the one of the framework is an archive with classes. */
    private static String jars() {
        String[] paths = System.getenv("BOOTCLASSPATH").split(":");
        long there = Arrays.stream(paths).filter(path -> new File(path).length() > 0).count();
        boolean others = Arrays.stream(new File("/system/framework").list()).anyMatch(name -> name.endsWith(".dex") || name.endsWith(".json"));
        try (ZipFile jar = new ZipFile("/system/framework/framework.jar"); InputStream classes = jar.getInputStream(jar.getEntry("classes.dex"))) {
            return (there == paths.length) + " " + new String(classes.readNBytes(3), StandardCharsets.UTF_8) + ", others " + others + ", own class " + loads(paths[0]);
        } catch (IOException e) {
            return e.toString();
        }
    }

    /** If a loader of the app finds a class in a JAR of the system, which is another one than that of the system. */
    @SuppressWarnings("deprecation")
    private static boolean loads(String jar) throws IOException {
        Class<?> own = new DexFile(jar).loadClass("java/util/Optional", new PathClassLoader("", null));
        return own != null && own != java.util.Optional.class && own.getName().equals("java.util.Optional");
    }

    private static List<String> names() {
        List<String> names = new ArrayList<>();
        for (String id : new File("/proc/self/task").list()) {
            String name = text("/proc/self/task/" + id + "/comm");
            names.add(name.startsWith(".bareapk") ? name.substring(1) : name);
        }
        return names;
    }

    /** Apps about hardware read it like this, because no public class has it. */
    private String capacity() {
        try {
            Class<?> type = Class.forName("com.android.internal.os.PowerProfile");
            Object profile = type.getConstructor(Context.class).newInstance(this);
            return type.getMethod("getBatteryCapacity").invoke(profile) + " " + type.getMethod("getAveragePower", String.class).invoke(profile, "battery.capacity");
        } catch (ReflectiveOperationException e) {
            return e.toString();
        }
    }

    private static String log() {
        try {
            return new String(Runtime.getRuntime().exec(new String[] {"logcat", "-d"}).getInputStream().readAllBytes(), StandardCharsets.UTF_8);
        } catch (IOException e) {
            return "BareAPK: " + e;
        }
    }

    private String example() {
        return Settings.Global.getString(getContentResolver(), "example");
    }

    private static String language(Configuration configuration) {
        return configuration.getLocales().get(0).toLanguageTag() + " " + configuration.fontScale;
    }

    private static String text(String path) {
        try {
            return new String(Files.readAllBytes(new File(path).toPath()), StandardCharsets.UTF_8).trim();
        } catch (IOException e) {
            return e.getClass().getSimpleName();
        }
    }

    private String photos() {
        String[] columns = {MediaStore.Images.Media.DISPLAY_NAME, MediaStore.Images.Media.RELATIVE_PATH, MediaStore.Images.Media.SIZE, MediaStore.Images.Media.DATE_MODIFIED, MediaStore.Images.Media.OWNER_PACKAGE_NAME};
        StringBuilder out = new StringBuilder();
        try (Cursor rows = getContentResolver().query(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, columns, null, null, MediaStore.Images.Media.DISPLAY_NAME)) {
            while (rows.moveToNext()) {
                for (int n = 0; n < columns.length; n++) out.append(n == 0 ? "[" : " ").append(rows.getString(n));
                out.append(']');
            }
        }
        return out.toString();
    }

    private void listen() {
        ContentObserver settings = new ContentObserver(new Handler()) {
            @Override public void onChange(boolean own) {
                say("example is " + example());
            }
        };
        getContentResolver().registerContentObserver(Settings.Global.getUriFor("example"), false, settings);
        ContentObserver gallery = new ContentObserver(new Handler()) {
            @Override public void onChange(boolean own, Uri uri) {
                say("photos are " + photos());
            }
        };
        getContentResolver().registerContentObserver(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, gallery);
        registerReceiver(new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                say("zone is " + TimeZone.getDefault().getID() + ", told " + intent.getStringExtra("time-zone"));
            }
        }, new IntentFilter(Intent.ACTION_TIMEZONE_CHANGED));
    }

    @Override public void onConfigurationChanged(Configuration now) {
        super.onConfigurationChanged(now);
        say("language is " + language(now));
    }
}
