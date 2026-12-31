package com.bareapk.systemtest;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.PackageManager.NameNotFoundException;
import android.content.pm.PermissionGroupInfo;
import android.content.pm.PermissionInfo;
import android.net.Uri;
import android.os.Build;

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

    /** Which programs open links. Apps ask this before they start one. */
    static String links(Context context) {
        PackageManager packages = context.getPackageManager();
        Intent page = new Intent(Intent.ACTION_VIEW, Uri.parse("https://bareapk.com/"));
        Intent film = new Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse("https://bareapk.com/a.mp4"), "video/mp4");
        Intent mail = new Intent(Intent.ACTION_SENDTO, Uri.parse("mailto:a@bareapk.com"));
        Intent foreign = new Intent(page).setPackage("com.example.nothing");
        return (page.resolveActivity(packages) != null) + " " + packages.queryIntentActivities(page, 0).size() + " "
                + (film.resolveActivity(packages) != null) + " " + (mail.resolveActivity(packages) != null) + " "
                + foreign.resolveActivity(packages);
    }

    private Device() {}
}
