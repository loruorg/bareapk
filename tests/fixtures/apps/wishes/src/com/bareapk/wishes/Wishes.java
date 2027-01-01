package com.bareapk.wishes;

import android.app.Activity;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.ComponentName;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.os.IBinder;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Log;
import java.security.KeyPairGenerator;

/** Asks for what only a certified phone has, as the libraries of Google do. */
public class Wishes extends Activity implements ServiceConnection {
    private static void log(String text) {
        Log.i("Wishes", text);
    }

    private boolean has(String name) {
        try {
            getPackageManager().getPackageInfo(name, PackageManager.GET_SIGNING_CERTIFICATES);
            return true;
        } catch (PackageManager.NameNotFoundException e) {
            return false;
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        log("other " + has("com.example.none"));
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        switch (intent.getAction()) {
            case "store" -> {
                log("store " + has("com.android.vending"));
                Intent check = new Intent("com.google.android.play.core.integrityservice.BIND_INTEGRITY_SERVICE");
                log("check " + bindService(check.setPackage("com.android.vending"), this, BIND_AUTO_CREATE));
            }
            case "services" -> log("services " + has("com.google.android.gms") + " " + has("com.google.android.gms"));
            case "proof" -> {
                try {
                    KeyPairGenerator keys = KeyPairGenerator.getInstance("EC", "AndroidKeyStore");
                    keys.initialize(new KeyGenParameterSpec.Builder("proof", KeyProperties.PURPOSE_SIGN)
                            .setAttestationChallenge(new byte[] {1, 2, 3}).build());
                    keys.generateKeyPair();
                    log("proof made");
                } catch (Exception e) {
                    log("proof " + e.getClass().getSimpleName());
                }
            }
            default -> log("no wish " + intent.getAction());
        }
    }

    @Override
    public void onServiceConnected(ComponentName name, IBinder service) {
        log("connected");
    }

    @Override
    public void onServiceDisconnected(ComponentName name) {
        log("disconnected");
    }
}
