package com.bareapk.vault;

import android.app.Activity;
import android.app.KeyguardManager;
import android.content.Intent;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricManager.Authenticators;
import android.hardware.biometrics.BiometricPrompt;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.SystemClock;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Log;
import java.security.KeyStore;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;

/** An app with secrets: it asks for the PIN of the device, and its keys wait for it. Each step is the action of an intent. */
public class Vault extends Activity {
    private static final int PIN = Authenticators.DEVICE_CREDENTIAL;
    private Cipher cipher;

    private interface Step {
        void run() throws Exception;
    }

    private static void log(String text) {
        Log.i("Vault", text);
    }

    private static void step(String name, Step step) {
        try {
            step.run();
        } catch (Exception e) {
            Throwable cause = e.getCause();
            log(name + " " + e.getClass().getSimpleName() + (cause == null ? "" : " of " + cause.getClass().getSimpleName()));
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        step("start", () -> act("state"));
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        step(intent.getAction(), () -> act(intent.getAction()));
    }

    private void act(String action) throws Exception {
        switch (action) {
            case "state" -> state();
            case "prompt" -> prompt("prompt", null, new CancellationSignal());
            case "cancel" -> {
                CancellationSignal signal = new CancellationSignal();
                prompt("cancel", null, signal);
                getMainExecutor().execute(() -> findViewById(android.R.id.content).postDelayed(signal::cancel, 700));
            }
            case "confirm" -> startActivityForResult(
                    getSystemService(KeyguardManager.class).createConfirmDeviceCredentialIntent("Open the vault", "To see it"), 5);
            case "make" -> {
                make("each", 0);
                make("while", 1);
                log("made " + keys());
            }
            case "each" -> {
                step("before", () -> encrypt("each").doFinal(new byte[20]));
                cipher = encrypt("each");
                prompt("each", new BiometricPrompt.CryptoObject(cipher), new CancellationSignal());
            }
            case "while" -> {
                log("while " + encrypt("while").doFinal(new byte[20]).length);
                SystemClock.sleep(1200);
                step("later", () -> encrypt("while"));
            }
            default -> log("no step " + action);
        }
    }

    private void state() {
        KeyguardManager guard = getSystemService(KeyguardManager.class);
        BiometricManager biometrics = getSystemService(BiometricManager.class);
        log("secure " + guard.isDeviceSecure() + " " + guard.isKeyguardSecure() + " " + guard.isDeviceLocked());
        log("can " + biometrics.canAuthenticate(PIN) + " " + biometrics.canAuthenticate(Authenticators.BIOMETRIC_STRONG) + " "
                + biometrics.canAuthenticate(Authenticators.BIOMETRIC_STRONG | PIN));
        log("confirm " + (guard.createConfirmDeviceCredentialIntent("a", "b") != null));
        step("key", () -> make("early", 0));
        step("keys", () -> log("keys " + keys()));
    }

    private void prompt(String name, BiometricPrompt.CryptoObject crypto, CancellationSignal signal) {
        BiometricPrompt prompt = new BiometricPrompt.Builder(this).setTitle("Unlock notes").setSubtitle("They are yours")
                .setAllowedAuthenticators(PIN).build();
        BiometricPrompt.AuthenticationCallback callback = new BiometricPrompt.AuthenticationCallback() {
            @Override
            public void onAuthenticationError(int code, CharSequence text) {
                log(name + " error " + code);
            }

            @Override
            public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult result) {
                log(name + " right " + result.getAuthenticationType());
                if (crypto != null) {
                    step("after", () -> log("after " + cipher.doFinal(new byte[20]).length));
                }
            }
        };
        if (crypto == null) {
            prompt.authenticate(signal, getMainExecutor(), callback);
        } else {
            prompt.authenticate(crypto, signal, getMainExecutor(), callback);
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        log("confirmed " + request + " " + result);
    }

    private static KeyStore store() throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        return store;
    }

    private static String keys() throws Exception {
        java.util.List<String> names = java.util.Collections.list(store().aliases());
        java.util.Collections.sort(names);
        return names.toString();
    }

    private static void make(String name, int seconds) throws Exception {
        KeyGenerator generator = KeyGenerator.getInstance("AES", "AndroidKeyStore");
        generator.init(new KeyGenParameterSpec.Builder(name, KeyProperties.PURPOSE_ENCRYPT)
                .setBlockModes("GCM").setEncryptionPaddings("NoPadding").setUserAuthenticationRequired(true)
                .setUserAuthenticationParameters(seconds, KeyProperties.AUTH_DEVICE_CREDENTIAL).build());
        generator.generateKey();
    }

    private static Cipher encrypt(String name) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, (SecretKey) store().getKey(name, null));
        return cipher;
    }
}
