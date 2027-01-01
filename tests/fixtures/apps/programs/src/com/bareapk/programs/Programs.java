package com.bareapk.programs;

import android.app.Activity;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.os.Binder;
import android.os.Build;
import android.os.Bundle;
import android.os.Debug;
import android.os.FileObserver;
import android.os.PerformanceHintManager;
import android.os.StatFs;
import android.provider.Settings;
import android.system.ErrnoException;
import android.system.Os;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.TreeSet;
import java.util.concurrent.TimeUnit;

/** Programs that an app starts, and what the shell of the device does to it. */
public class Programs extends Activity {
    private FileObserver observer;

    private static void log(String text) {
        Log.i("Programs", text);
    }

    private static String read(InputStream in) throws IOException {
        return new String(in.readAllBytes(), StandardCharsets.UTF_8).trim().replace('\n', '|');
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(() -> {
            try {
                run();
            } catch (Exception e) {
                log("failed " + Log.getStackTraceString(e));
            }
            runOnUiThread(this::watch);
        }).start();
    }

    private void run() throws Exception {
        Process one = Runtime.getRuntime().exec("echo one two");
        log("out " + read(one.getInputStream()) + " code " + one.waitFor());
        Process words = Runtime.getRuntime().exec(new String[] {"sh", "-c", "echo $A; echo err >&2; exit 3"},
                new String[] {"A=b c"});
        log("out " + read(words.getInputStream()) + " err " + read(words.getErrorStream()) + " code " + words.waitFor());
        ProcessBuilder builder = new ProcessBuilder("sh", "-c", "pwd; echo err >&2").directory(getFilesDir());
        builder.redirectErrorStream(true);
        String both = read(builder.start().getInputStream());
        log("both " + both.replace(getFilesDir().getPath(), "FILES"));
        Process cat = Runtime.getRuntime().exec("tr a-z A-Z");
        cat.getOutputStream().write("hello\nthere\n".getBytes());
        cat.getOutputStream().close();
        log("piped " + read(cat.getInputStream()) + " code " + cat.waitFor());
        Process sleep = Runtime.getRuntime().exec("sleep 100");
        log("waits " + sleep.waitFor(50, TimeUnit.MILLISECONDS) + " alive " + sleep.isAlive());
        sleep.destroy();
        log("killed " + sleep.waitFor());
        Process other = Runtime.getRuntime().exec("sleep 100");
        int pid = Integer.parseInt(other.toString().replaceAll("^\\D*(\\d+).*", "$1"));
        Os.kill(pid, 0);
        android.os.Process.killProcess(pid);
        log("by its number " + other.waitFor());
        // A program that has hardly begun hears a signal too.
        int ended = 0;
        for (int i = 0; i < 20; i++) {
            Process soon = Runtime.getRuntime().exec("sleep 100");
            android.os.Process.killProcess(Integer.parseInt(soon.toString().replaceAll("^\\D*(\\d+).*", "$1")));
            ended += soon.waitFor() == 137 ? 1 : 0;
        }
        log("at once " + ended);
        try {
            Os.kill(pid, 0);
            log("it is still there");
        } catch (ErrnoException e) {
            log("then " + e.getMessage());
        }
        try {
            Runtime.getRuntime().exec("su");
        } catch (IOException e) {
            log("su: " + e.getMessage());
        }
        File file = new File(getFilesDir(), "out.txt");
        Process redirected = new ProcessBuilder("sh", "-c", "seq 3").redirectOutput(file).start();
        redirected.waitFor();
        // The file belongs to the app, so the process has no stream that would close it.
        log("file " + file.length() + " " + redirected.getInputStream().getClass().getSimpleName());
        Process prop = Runtime.getRuntime().exec("getprop ro.build.version.sdk");
        log("sdk " + read(prop.getInputStream()));
        // The library of this app is a program as well.
        Process own = new ProcessBuilder(getApplicationInfo().nativeLibraryDir + "/libprograms.so").start();
        log("own " + read(own.getInputStream()) + " err " + read(own.getErrorStream()) + " code " + own.waitFor());
        device();
    }

    /** What apps ask about the device and their process. */
    private void device() throws IllegalAccessException {
        StatFs data = new StatFs("/data");
        StatFs own = new StatFs(getFilesDir().getPath());
        log("room " + (data.getAvailableBytes() > 0) + " " + (data.getTotalBytes() == own.getTotalBytes()));
        PerformanceHintManager hints = getSystemService(PerformanceHintManager.class);
        int[] threads = {android.os.Process.myTid()};
        log("hints " + hints.getPreferredUpdateRateNanos() + " " + hints.createHintSession(threads, 16_666_666));
        log("statistics " + Debug.getRuntimeStats().size() + " "
                + (Long.parseLong(Debug.getRuntimeStat("art.gc.bytes-allocated")) > 0));
        build();
        long before = Binder.clearCallingIdentity();
        int caller = Binder.getCallingUidOrThrow();
        Binder.restoreCallingIdentity(before);
        try {
            Binder.getCallingUidOrThrow();
            log("somebody calls");
        } catch (IllegalStateException e) {
            log("caller " + (caller == getApplicationInfo().uid) + " then nobody");
        }
    }

    /** All names of the device are its own, and nothing says that it is one for developers. */
    private void build() throws IllegalAccessException {
        String wanted = "BareAPK/bareapk/bareapk:" + Build.VERSION.RELEASE + "/" + Build.ID + "/"
                + Build.VERSION.INCREMENTAL + ":user/release-keys";
        log("build " + Build.FINGERPRINT.equals(wanted) + " " + Build.DISPLAY.equals(Build.ID) + " " + Build.TYPE + " "
                + Build.TAGS);
        log("names " + Build.BRAND + " " + Build.MANUFACTURER + " " + Build.MODEL + " " + Build.PRODUCT + " "
                + Build.DEVICE + " " + Build.BOARD + " " + Build.HARDWARE + " " + Build.USER + " " + Build.HOST);
        Set<String> parts = new TreeSet<>();
        for (Build.Partition part : Build.getFingerprintedPartitions()) {
            parts.add(part.getFingerprint());
        }
        log("partitions " + parts.size() + " " + parts.contains(wanted));
        List<String> odd = new ArrayList<>();
        for (Class<?> type : new Class<?>[] {Build.class, Build.VERSION.class}) {
            for (Field field : type.getFields()) {
                String text = field.getType() == String.class ? String.valueOf(field.get(null)).toLowerCase(Locale.ROOT) : "";
                for (String word : new String[] {"-keys", "debug", "sdk", "emu", "generic", "goldfish", "ranchu", "google"}) {
                    if (text.replace("release-keys", "").contains(word)) {
                        odd.add(field.getName() + "=" + text);
                    }
                }
            }
        }
        log("odd " + odd);
        List<String> root = new ArrayList<>();
        for (String folder : System.getenv("PATH").split(":")) {
            for (String name : new String[] {"su", "magisk", "busybox"}) {
                if (new File(folder, name).exists()) {
                    root.add(folder + "/" + name);
                }
            }
        }
        log("root " + root);
    }

    private void watch() {
        File folder = new File(getFilesDir(), "watched");
        folder.mkdir();
        observer = new FileObserver(folder, FileObserver.CREATE | FileObserver.CLOSE_WRITE | FileObserver.DELETE) {
            @Override
            public void onEvent(int event, String path) {
                log("event " + (event & FileObserver.ALL_EVENTS) + " " + path);
                if ((event & FileObserver.DELETE) != 0) {
                    runOnUiThread(Programs.this::connect);
                }
            }
        };
        observer.startWatching();
        File file = new File(folder, "a");
        try (FileOutputStream out = new FileOutputStream(file)) {
            out.write(1);
        } catch (IOException e) {
            log("failed " + e);
        }
        file.delete();
    }

    private void connect() {
        ConnectivityManager manager = getSystemService(ConnectivityManager.class);
        manager.registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                log("network online " + (manager.getActiveNetwork() != null));
            }

            @Override
            public void onLost(Network network) {
                log("network lost " + (manager.getActiveNetwork() != null));
            }
        });
        // What libraries for work in the background wait for.
        NetworkRequest request = new NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .addCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
                .build();
        manager.registerNetworkCallback(request, new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                NetworkCapabilities has = manager.getNetworkCapabilities(network);
                log("network asked, login page " + has.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL));
            }

            @Override
            public void onLost(Network network) {
                log("network asked, lost");
            }
        });
    }

    @Override
    protected void onStop() {
        super.onStop();
        getSharedPreferences("state", 0).edit().putInt("stops", 1).apply();
        log("onStop finishing " + isFinishing());
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        log("saved");
    }

    @Override
    protected void onNewIntent(android.content.Intent intent) {
        super.onNewIntent(intent);
        log("intent " + intent.getAction() + " " + intent.getIntExtra("n", 0) + " "
                + Settings.System.getString(getContentResolver(), "a"));
    }
}
