package com.bareapk.others;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ActivityInfo;
import android.content.pm.ApplicationInfo;
import android.content.pm.FeatureInfo;
import android.content.pm.LauncherApps;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.PackageManager.NameNotFoundException;
import android.content.pm.ResolveInfo;
import android.content.pm.Signature;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.hardware.ConsumerIrManager;
import android.hardware.biometrics.BiometricManager;
import android.hardware.fingerprint.FingerprintManager;
import android.net.Uri;
import android.net.wifi.aware.WifiAwareManager;
import android.net.wifi.p2p.WifiP2pManager;
import android.nfc.NfcAdapter;
import android.os.Bundle;
import android.os.Handler;
import android.os.UserHandle;
import android.provider.MediaStore;
import android.provider.Settings;
import android.util.Log;
import android.view.inputmethod.InputMethodInfo;
import android.view.inputmethod.InputMethodManager;
import android.webkit.WebView;
import java.io.File;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** What an app sees of the features of its phone and of the other apps on it, and what it hears when those change. */
public class Others extends Activity {
    private static final String NOTES = "org.example.notes";
    private PackageManager packages;

    private static void say(String text) {
        Log.i("Others", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        packages = getPackageManager();
        features();
        hardware();
        notes();
        lists();
        intents();
        keyboard();
        web();
        listen();
        direct(() -> startActivityForResult(packages.getLaunchIntentForPackage(NOTES), 7));
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        say("opened notes: " + request + " " + result + " " + data + ", others seen " + sees("org.example.more"));
    }

    private void features() {
        int wrong = 0;
        for (FeatureInfo feature : packages.getSystemAvailableFeatures()) {
            if (feature.name != null && !packages.hasSystemFeature(feature.name, feature.version)) wrong++;
        }
        say("features: special " + packages.hasSystemFeature("org.example.special") + " " + packages.hasSystemFeature("org.example.special", 3) + " " + packages.hasSystemFeature("org.example.special", 4)
            + ", print " + packages.hasSystemFeature(PackageManager.FEATURE_PRINTING) + ", calls " + packages.hasSystemFeature(PackageManager.FEATURE_TELEPHONY) + ", " + wrong + " wrong in the list");
    }

    /** Hardware that the phone names and that nothing stands behind: it is there and switched off. */
    private void hardware() {
        NfcAdapter nfc = NfcAdapter.getDefaultAdapter(this);
        nfc.enableReaderMode(this, tag -> say("a tag"), NfcAdapter.FLAG_READER_NFC_A, null);
        nfc.disableReaderMode(this);
        FingerprintManager fingers = getSystemService(FingerprintManager.class);
        say("nfc " + nfc.isEnabled() + ", fingers " + fingers.isHardwareDetected() + " " + fingers.hasEnrolledFingerprints()
            + ", proof " + getSystemService(BiometricManager.class).canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG)
            + ", infrared " + getSystemService(ConsumerIrManager.class).hasIrEmitter() + ", near " + getSystemService(WifiAwareManager.class).isAvailable());
    }

    private void direct(Runnable next) {
        WifiP2pManager direct = getSystemService(WifiP2pManager.class);
        WifiP2pManager.Channel channel = direct.initialize(this, getMainLooper(), null);
        direct.discoverPeers(channel, new WifiP2pManager.ActionListener() {
            @Override public void onSuccess() {
                say("direct found something");
            }

            @Override public void onFailure(int reason) {
                direct.requestPeers(channel, peers -> {
                    say("direct " + reason + ", peers " + peers.getDeviceList());
                    next.run();
                });
            }
        });
    }

    private boolean sees(String name) {
        try {
            return packages.getPackageInfo(name, 0).packageName.equals(name);
        } catch (NameNotFoundException e) {
            return false;
        }
    }

    private void notes() {
        try {
            PackageInfo info = packages.getPackageInfo(NOTES, PackageManager.GET_SIGNING_CERTIFICATES | PackageManager.GET_PERMISSIONS | PackageManager.GET_ACTIVITIES);
            ApplicationInfo app = info.applicationInfo;
            say(packages.getApplicationLabel(app) + " " + info.versionName + " " + info.getLongVersionCode() + ", " + info.firstInstallTime + " " + info.lastUpdateTime
                + ", by " + packages.getInstallSourceInfo(NOTES).getInstallingPackageName() + ", asks " + String.join(" ", info.requestedPermissions) + ", " + info.activities.length + " activities");
            say("system " + ((app.flags & ApplicationInfo.FLAG_SYSTEM) != 0) + ", own user " + (app.uid > 10000 && app.uid != getApplicationInfo().uid) + " " + Arrays.toString(packages.getPackagesForUid(app.uid)) + " " + packages.getNameForUid(app.uid));
            Signature[] signers = info.signingInfo.getApkContentsSigners();
            File file = new File(app.sourceDir);
            PackageInfo read = packages.getPackageArchiveInfo(app.sourceDir, PackageManager.GET_SIGNING_CERTIFICATES);
            say("file " + file.getName() + " " + file.canRead() + ", " + read.packageName + " " + read.versionName + ", " + signers.length + " signer, same in the file " + Arrays.equals(signers, read.signingInfo.getApkContentsSigners())
                + ", same as settings " + packages.checkSignatures(NOTES, "com.android.settings") + ", settings as android " + packages.checkSignatures("android", "com.android.settings"));
            Drawable icon = packages.getApplicationIcon(NOTES);
            Bitmap picture = Bitmap.createBitmap(96, 96, Bitmap.Config.ARGB_8888);
            icon.setBounds(0, 0, 96, 96);
            icon.draw(new Canvas(picture));
            say("icon " + icon.getClass().getSimpleName() + ", its middle " + Integer.toHexString(picture.getPixel(48, 48)) + ", beside it " + (picture.getPixel(48, 10) >>> 24));
        } catch (NameNotFoundException e) {
            say("no notes: " + e);
        }
    }

    private void lists() {
        List<String> all = new ArrayList<>();
        for (PackageInfo info : packages.getInstalledPackages(0)) all.add(info.packageName);
        boolean sorted = true;
        for (int i = 1; i < all.size(); i++) sorted &= all.get(i - 1).hashCode() <= all.get(i).hashCode();
        say("installed: sorted " + sorted + ", once " + (all.stream().distinct().count() == all.size()) + ", has " + all.containsAll(List.of("android", "com.android.settings", "com.android.shell", "com.bareapk.others", NOTES, "com.android.phone"))
            + ", hidden " + all.contains("org.example.hidden") + " " + sees("org.example.hidden") + ", apps " + (packages.getInstalledApplications(0).size() == all.size()));
        try {
            PackageInfo dialer = packages.getPackageInfo("com.google.android.dialer", 0);
            PackageInfo settings = packages.getPackageInfo("com.android.settings", 0);
            say("dialer " + dialer.versionName + " " + dialer.getLongVersionCode() + " " + dialer.applicationInfo.loadLabel(packages) + ", settings " + settings.versionName + " " + settings.applicationInfo.uid + " " + settings.sharedUserId + " " + settings.applicationInfo.sourceDir);
        } catch (NameNotFoundException e) {
            say("one is missing: " + e);
        }
    }

    private String opens(Intent intent) {
        ResolveInfo found = packages.resolveActivity(intent, 0);
        if (found == null) return "nothing";
        ActivityInfo activity = found.activityInfo;
        return new ComponentName(activity.packageName, activity.name).flattenToShortString();
    }

    private void intents() {
        say("opens " + opens(new Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com"))) + ", " + opens(new Intent(Intent.ACTION_DIAL)) + ", " + opens(new Intent(Settings.ACTION_WIFI_SETTINGS))
            + ", " + opens(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName()))) + ", " + opens(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("text/plain"))
            + ", " + opens(new Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/png")) + ", " + opens(Intent.createChooser(new Intent(Intent.ACTION_SEND), null)));
        // Nothing in the manifest says that the app looks for a camera.
        say("camera " + opens(new Intent(MediaStore.ACTION_IMAGE_CAPTURE)) + ", from home " + opens(packages.getLaunchIntentForPackage(NOTES)) + ", hidden " + packages.getLaunchIntentForPackage("org.example.hidden"));
        List<String> names = new ArrayList<>();
        for (ResolveInfo one : packages.queryIntentActivities(new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)) names.add(one.loadLabel(packages).toString());
        say("on the home screen " + names.contains("Notes") + " " + names.contains("Settings") + " " + names.contains("Others") + " " + names.contains("Hidden"));
        try {
            startActivity(new Intent("org.example.NOBODY"));
        } catch (RuntimeException e) {
            say("nobody: " + e.getClass().getSimpleName());
        }
        try {
            startActivity(new Intent(Intent.ACTION_CALL, Uri.parse("tel:1")));
        } catch (RuntimeException e) {
            say("call: " + e.getClass().getSimpleName());
        }
    }

    private void keyboard() {
        List<String> names = new ArrayList<>();
        for (InputMethodInfo one : getSystemService(InputMethodManager.class).getInputMethodList()) names.add(one.getId() + " " + one.loadLabel(packages));
        say("keyboards " + names + ", chosen " + Settings.Secure.getString(getContentResolver(), Settings.Secure.DEFAULT_INPUT_METHOD) + ", seen " + sees("com.google.android.inputmethod.latin"));
    }

    private void web() {
        boolean before = sees("com.google.android.webview");
        PackageInfo web = WebView.getCurrentWebViewPackage();
        try {
            PackageInfo found = packages.getPackageInfo(web.packageName, 0);
            say("web view " + before + ", then " + web.packageName + ", same version " + (found.versionName.equals(web.versionName) && found.versionCode == web.versionCode));
        } catch (NameNotFoundException e) {
            say("web view is missing: " + e);
        }
    }

    private void listen() {
        IntentFilter filter = new IntentFilter(Intent.ACTION_PACKAGE_ADDED);
        filter.addAction(Intent.ACTION_PACKAGE_REMOVED);
        filter.addAction(Intent.ACTION_PACKAGE_REPLACED);
        filter.addDataScheme("package");
        registerReceiver(new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                String name = intent.getData().getSchemeSpecificPart();
                say(intent.getAction().replace("android.intent.action.", "") + " " + name + ", user " + (intent.getIntExtra(Intent.EXTRA_UID, 0) > 10000) + ", replacing " + intent.getBooleanExtra(Intent.EXTRA_REPLACING, false) + ", seen " + version(name));
            }
        }, filter);
        getSystemService(LauncherApps.class).registerCallback(new LauncherApps.Callback() {
            @Override public void onPackageAdded(String name, UserHandle user) {
                say("launcher added " + name);
            }

            @Override public void onPackageChanged(String name, UserHandle user) {
                say("launcher changed " + name);
            }

            @Override public void onPackageRemoved(String name, UserHandle user) {
                say("launcher removed " + name);
            }

            @Override public void onPackagesAvailable(String[] names, UserHandle user, boolean replacing) {}

            @Override public void onPackagesUnavailable(String[] names, UserHandle user, boolean replacing) {}
        }, new Handler(getMainLooper()));
    }

    private String version(String name) {
        try {
            return packages.getPackageInfo(name, 0).versionName;
        } catch (NameNotFoundException e) {
            return "nothing";
        }
    }
}
