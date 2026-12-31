package com.bareapk.again;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Paths;

/** Starts itself again through an activity in another process, as apps do after their settings have changed. */
public class Again extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        String action = String.valueOf(getIntent().getAction());
        switch (action) {
            case "break":
                install(null);
                return;
            case "install":
                install(getPackageCodePath());
                return;
            case "other":
                install("/system/framework/framework-res.apk");
                return;
            default:
                break;
        }
        SharedPreferences kept = getPreferences(MODE_PRIVATE);
        if (kept.getBoolean("done", false)) {
            Log.i("Again", "after the update");
            return;
        }
        int turn = getIntent().getIntExtra("turn", 0);
        Log.i("Again", "turn " + turn + " " + getIntent().getStringExtra("text"));
        if (turn < 2) {
            Intent next = new Intent(this, Again.class).putExtra("turn", turn + 1).putExtra("text", "t" + turn)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK);
            startActivity(new Intent(this, Other.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    .putExtra("next", next).putExtra("pid", Process.myPid()));
            if (turn == 1) {
                Runtime.getRuntime().exit(0);
            }
        } else {
            kept.edit().putBoolean("done", true).commit();
        }
    }

    /** Installs an APK, or a file that is none. */
    private void install(String file) {
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, 99);
                Log.i("Again", "status " + status);
                if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                    startActivity(intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class));
                } else {
                    // The next try has a receiver of its own.
                    unregisterReceiver(this);
                }
            }
        }, new IntentFilter("status"), RECEIVER_NOT_EXPORTED);
        PackageInstaller installer = getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams wish =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        try (PackageInstaller.Session session = installer.openSession(installer.createSession(wish))) {
            byte[] apk = file == null ? new byte[100] : Files.readAllBytes(Paths.get(file));
            try (OutputStream out = session.openWrite("base.apk", 0, apk.length)) {
                out.write(apk);
                session.fsync(out);
            }
            Log.i("Again", "session " + session.getNames()[0] + " " + installer.getMySessions().size() + " "
                    + getPackageManager().canRequestPackageInstalls());
            session.commit(PendingIntent.getBroadcast(this, 0, new Intent("status").setPackage(getPackageName()),
                    PendingIntent.FLAG_MUTABLE | PendingIntent.FLAG_UPDATE_CURRENT).getIntentSender());
        } catch (IOException e) {
            Log.i("Again", "failed " + e);
        }
    }
}
