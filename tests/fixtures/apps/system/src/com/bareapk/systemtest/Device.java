package com.bareapk.systemtest;

import android.app.AlarmManager;
import android.app.AppOpsManager;
import android.app.PendingIntent;
import android.app.WallpaperManager;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.app.usage.UsageStatsManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.PackageManager.NameNotFoundException;
import android.content.pm.PermissionGroupInfo;
import android.content.pm.PermissionInfo;
import android.hardware.Camera;
import android.media.MediaPlayer;
import android.media.RingtoneManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.Process;
import android.provider.CallLog;
import android.provider.Settings;
import android.view.inputmethod.InputMethodManager;
import android.view.inputmethod.InputMethodSubtype;

import java.io.File;

/** What each device knows about its own packages and permissions. */
final class Device {
    static String packages(Context context) throws NameNotFoundException {
        PackageManager packages = context.getPackageManager();
        PackageInfo platform = packages.getPackageInfo("android", PackageManager.GET_SIGNATURES);
        PackageInfo shell = packages.getPackageInfo("com.android.shell", PackageManager.GET_PERMISSIONS);
        return platform.versionName.equals(Build.VERSION.RELEASE) + " " + (platform.versionCode == Build.VERSION.SDK_INT)
                + " " + platform.applicationInfo.uid + " " + platform.signatures.length + " "
                + packages.checkSignatures("android", context.getPackageName()) + " "
                + packages.checkSignatures("android", "com.android.shell") + " " + shell.applicationInfo.uid + " "
                + (shell.requestedPermissions.length > 300);
    }

    static String permissions(Context context) throws NameNotFoundException {
        PackageManager packages = context.getPackageManager();
        PermissionInfo camera = packages.getPermissionInfo("android.permission.CAMERA", 0);
        PermissionGroupInfo group = packages.getPermissionGroupInfo("android.permission-group.CAMERA", 0);
        String none;
        try {
            none = packages.getPermissionInfo("android.permission.NOT_THERE", 0).name;
        } catch (NameNotFoundException e) {
            none = "none";
        }
        return camera.packageName + " " + camera.getProtection() + " " + camera.loadLabel(packages) + ", "
                + group.loadLabel(packages) + " " + (packages.getAllPermissionGroups(0).size() > 8) + " " + none;
    }

    /** A device without cameras. Apps for old phones use the first one and do not ask if it is there. */
    @SuppressWarnings("deprecation")
    static String cameras() {
        return Camera.getNumberOfCameras() + " " + thrown(() -> Camera.getCameraInfo(0, new Camera.CameraInfo()))
                + thrown(() -> Camera.open(0)) + Camera.open();
    }

    /** Which programs open links. Apps ask this before they start one. */
    static String links(Context context) {
        PackageManager packages = context.getPackageManager();
        Intent page = new Intent(Intent.ACTION_VIEW, Uri.parse("https://bareapk.com/"));
        Intent film = new Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse("https://bareapk.com/a.mp4"), "video/mp4");
        Intent mail = new Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:a@bareapk.com"));
        Intent wallpaper = new Intent(WallpaperManager.ACTION_CHANGE_LIVE_WALLPAPER);
        Intent foreign = new Intent(page).setPackage("com.example.nothing");
        return (page.resolveActivity(packages) != null) + " " + packages.queryIntentActivities(page, 0).size() + " "
                + (film.resolveActivity(packages) != null) + " " + (mail.resolveActivity(packages) != null) + " "
                + foreign.resolveActivity(packages) + " " + (wallpaper.resolveActivity(packages) != null);
    }

    /** What an app without the permissions hears. */
    static String refusals(Context context) {
        AlarmManager alarms = context.getSystemService(AlarmManager.class);
        Intent own = new Intent("com.bareapk.LATER").setPackage(context.getPackageName());
        PendingIntent later = PendingIntent.getBroadcast(context, 0, own, PendingIntent.FLAG_IMMUTABLE);
        JobInfo open = new JobInfo.Builder(1, new ComponentName(context, Reader.class)).setOverrideDeadline(1).build();
        return thrown(() -> context.sendBroadcast(new Intent(Intent.ACTION_BOOT_COMPLETED)))
                + thrown(() -> context.sendStickyBroadcast(own))
                + thrown(() -> context.getContentResolver().query(CallLog.Calls.CONTENT_URI, null, null, null, null))
                + thrown(() -> context.getSystemService(JobScheduler.class).schedule(open))
                + thrown(() -> alarms.setExact(AlarmManager.RTC, Long.MAX_VALUE, later))
                + thrown(() -> alarms.set(AlarmManager.RTC, Long.MAX_VALUE, later))
                + alarms.canScheduleExactAlarms() + " " + new File("/proc/stat").canRead();
    }

    /** What the app may do now. Libraries ask this before they use a file, a place or a window over others. */
    static String operations(Context context) {
        AppOpsManager operations = context.getSystemService(AppOpsManager.class);
        StringBuilder out = new StringBuilder();
        for (String name : new String[] {AppOpsManager.OPSTR_CAMERA, AppOpsManager.OPSTR_FINE_LOCATION,
                AppOpsManager.OPSTR_GET_USAGE_STATS, AppOpsManager.OPSTR_SYSTEM_ALERT_WINDOW}) {
            out.append(operations.unsafeCheckOpNoThrow(name, Process.myUid(), context.getPackageName())).append(' ');
        }
        return out.append(Environment.isExternalStorageLegacy()).append(' ')
                .append(Environment.isExternalStorageManager()).append(' ')
                .append(Settings.canDrawOverlays(context)).toString();
    }

    /** How long other apps were used, which this one may not see, and the language of the keyboard. */
    static String use(Context context) {
        UsageStatsManager usage = context.getSystemService(UsageStatsManager.class);
        long now = System.currentTimeMillis();
        InputMethodSubtype keyboard = context.getSystemService(InputMethodManager.class).getCurrentInputMethodSubtype();
        return usage.queryUsageStats(UsageStatsManager.INTERVAL_DAILY, 0, now).size() + " " + usage.queryEvents(0, now).hasNextEvent()
                + " " + keyboard.getLanguageTag() + " " + keyboard.getLocale() + " " + keyboard.getMode();
    }

    /** The sounds of the device. Clocks and messengers play them. */
    static String sounds(Context context) {
        RingtoneManager alarms = new RingtoneManager(context);
        alarms.setType(RingtoneManager.TYPE_ALARM);
        Uri message = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION);
        MediaPlayer player = MediaPlayer.create(context, message);
        int length = player.getDuration();
        player.release();
        Uri call = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE);
        return alarms.getCursor().getCount() + " " + (length > 500 && length < 700) + " "
                + RingtoneManager.getRingtone(context, call).getTitle(context);
    }

    private static String thrown(Runnable work) {
        try {
            work.run();
            return "- ";
        } catch (RuntimeException e) {
            return e.getClass().getSimpleName() + " ";
        }
    }

    private Device() {}
}
