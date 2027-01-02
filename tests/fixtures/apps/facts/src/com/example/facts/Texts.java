package com.example.facts;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.hardware.Sensor;
import android.hardware.SensorManager;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.hardware.display.DisplayManager;
import android.hardware.input.InputManager;
import android.media.AudioDeviceInfo;
import android.media.AudioManager;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaDrm;
import android.media.audiofx.AudioEffect;
import android.net.nsd.NsdManager;
import android.net.Uri;
import android.os.Looper;
import android.view.Display;
import android.view.InputDevice;
import android.view.accessibility.AccessibilityManager;
import android.view.inputmethod.InputMethodManager;
import android.database.Cursor;
import java.io.File;
import java.net.NetworkInterface;
import java.util.Arrays;
import java.util.Collections;
import java.util.UUID;
import java.util.stream.Collectors;

/** Everything else that an app can read and that could say who made this phone: lists, names of classes and files. */
final class Texts {
    private static final UUID WIDEVINE = new UUID(0xedef8ba979d64aceL, 0xa3c827dcd51d21edL);
    /** Files that are large, belong to other processes or never end. */
    private static final String SKIPPED = ".*/(task|fd|fdinfo|map_files|root|cwd|exe|mem|pagemap|clear_refs|kmsg|trace_pipe)(/.*)?";
    private static final long LARGEST = 1 << 20;

    private Texts() {}

    static void ask(Table table, Context context) {
        table.text("getprop", () -> Ways.run("getprop"));
        table.text("environment", () -> System.getenv().toString());
        table.text("System.getProperties", () -> System.getProperties().toString());
        for (String settings : new String[] {"global", "secure", "system"}) {
            table.text("Settings " + settings, () -> settings(context, settings));
        }
        lists(table, context);
        classes(table, context);
        for (String[] partition : Ways.PARTITIONS) {
            table.text(partition[1], () -> Ways.exists(partition[1]) ? Ways.file(partition[1]) : null);
        }
        for (String folder : new String[] {"/proc", "/proc/self", "/proc/net", "/proc/sys/kernel", "/sys/class", "/sys/devices", "/"}) {
            files(table, new File(folder), folder.equals("/sys/devices") ? 7 : folder.equals("/sys/class") ? 3 : 1);
        }
        for (String command : new String[] {"ps -A -o PID,USER,NAME,ARGS", "mount", "df", "id", "uname -a", "ip addr", "service list",
            "pm list packages -f", "ls -la / /data/local/tmp /sdcard", "hostname"}) {
            table.text("command " + command, () -> Ways.run("sh", "-c", command));
        }
    }

    private static String settings(Context context, String table) {
        StringBuilder out = new StringBuilder();
        try (Cursor all = context.getContentResolver().query(Uri.parse("content://settings/" + table), null, null, null, null)) {
            while (all != null && all.moveToNext()) {
                out.append(all.getString(all.getColumnIndexOrThrow("name"))).append('=')
                        .append(all.getString(all.getColumnIndexOrThrow("value"))).append('\n');
            }
        }
        return out.toString();
    }

    private static void lists(Table table, Context context) {
        SensorManager sensors = context.getSystemService(SensorManager.class);
        table.text("sensors", () -> sensors.getSensorList(Sensor.TYPE_ALL).stream().map(Sensor::toString).collect(Collectors.joining("\n")));
        table.text("codecs", () -> Arrays.stream(new MediaCodecList(MediaCodecList.ALL_CODECS).getCodecInfos())
                .map(MediaCodecInfo::getCanonicalName).collect(Collectors.joining("\n")));
        table.text("effects of sound", () -> Arrays.stream(AudioEffect.queryEffects()).map(e -> e.name + " " + e.implementor)
                .collect(Collectors.joining("\n")));
        AudioManager audio = context.getSystemService(AudioManager.class);
        table.text("devices of sound", () -> Arrays.stream(audio.getDevices(AudioManager.GET_DEVICES_ALL))
                .map(d -> d.getProductName() + " " + d.getAddress() + " " + d.getType()).collect(Collectors.joining("\n")));
        InputManager input = context.getSystemService(InputManager.class);
        table.text("devices of input", () -> Arrays.stream(input.getInputDeviceIds()).mapToObj(input::getInputDevice)
                .map(d -> d.getDescriptor() + " " + d).collect(Collectors.joining("\n")));
        DisplayManager displays = context.getSystemService(DisplayManager.class);
        table.text("displays", () -> Arrays.stream(displays.getDisplays()).map(Display::toString).collect(Collectors.joining("\n")));
        CameraManager cameras = context.getSystemService(CameraManager.class);
        table.text("cameras", () -> {
            StringBuilder out = new StringBuilder();
            for (String id : cameras.getCameraIdList()) {
                CameraCharacteristics one = cameras.getCameraCharacteristics(id);
                out.append(id).append(' ').append(one.get(CameraCharacteristics.INFO_VERSION)).append('\n');
            }
            return out.toString();
        });
        table.text("interfaces", () -> Collections.list(NetworkInterface.getNetworkInterfaces()).toString());
        PackageManager packages = context.getPackageManager();
        table.text("packages", () -> packages.getInstalledPackages(PackageManager.GET_ACTIVITIES | PackageManager.GET_PROVIDERS).stream()
                .map(Texts::described).collect(Collectors.joining("\n")));
        table.text("features", () -> Arrays.toString(packages.getSystemAvailableFeatures()));
        table.text("keyboards", () -> context.getSystemService(InputMethodManager.class).getInputMethodList().toString());
        table.text("accessibility", () -> context.getSystemService(AccessibilityManager.class).getInstalledAccessibilityServiceList().toString());
        table.text("media keys", () -> {
            try (MediaDrm drm = new MediaDrm(WIDEVINE)) {
                return drm.getPropertyString(MediaDrm.PROPERTY_VENDOR) + " " + drm.getPropertyString(MediaDrm.PROPERTY_DESCRIPTION);
            }
        });
    }

    private static String described(PackageInfo info) {
        StringBuilder out = new StringBuilder(info.packageName).append(' ').append(info.versionName).append(' ')
                .append(info.applicationInfo == null ? "" : info.applicationInfo.sourceDir);
        if (info.activities != null) {
            Arrays.stream(info.activities).forEach(one -> out.append(' ').append(one.name));
        }
        if (info.providers != null) {
            Arrays.stream(info.providers).forEach(one -> out.append(' ').append(one.authority));
        }
        return out.toString();
    }

    /** The classes behind the services, the threads and the calls that lead here. */
    private static void classes(Table table, Context context) {
        table.text("classes of the services", () -> {
            Class<?> manager = Class.forName("android.os.ServiceManager");
            StringBuilder out = new StringBuilder();
            for (String name : (String[]) manager.getMethod("listServices").invoke(null)) {
                Object service = manager.getMethod("getService", String.class).invoke(null, name);
                out.append(name).append(' ').append(service == null ? null : service.getClass().getName()).append('\n');
            }
            return out.toString();
        });
        table.text("threads", () -> Thread.getAllStackTraces().entrySet().stream()
                .map(e -> e.getKey().getName() + " " + Arrays.toString(e.getValue())).collect(Collectors.joining("\n")));
        table.text("loader of classes", () -> context.getClassLoader() + " " + ClassLoader.getSystemClassLoader()
                + " " + Looper.getMainLooper().getThread().getContextClassLoader());
        table.text("folders", () -> context.getFilesDir() + " " + context.getExternalFilesDir(null) + " " + context.getPackageCodePath()
                + " " + context.getApplicationInfo().nativeLibraryDir);
    }

    private static void files(Table table, File folder, int depth) {
        File[] all = folder.listFiles();
        if (all == null) {
            return;
        }
        for (File one : all) {
            String path = one.getPath();
            if (path.matches(SKIPPED)) {
                continue;
            }
            if (one.isDirectory() && depth > 1) {
                files(table, one, depth - 1);
            } else if (one.isFile() && one.canRead() && one.length() <= LARGEST) {
                table.text(path, () -> Machine.file(path));
            }
        }
    }
}
