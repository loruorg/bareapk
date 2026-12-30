package com.bareapk.safe;

import android.app.Activity;
import android.os.Bundle;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyInfo;
import android.security.keystore.KeyProperties;
import android.security.keystore.KeyProtection;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.security.KeyFactory;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.Signature;
import java.security.cert.X509Certificate;
import java.security.spec.ECGenParameterSpec;
import java.util.Arrays;
import java.util.Collections;
import javax.crypto.Cipher;
import javax.crypto.KeyAgreement;
import javax.crypto.KeyGenerator;
import javax.crypto.Mac;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.IvParameterSpec;
import javax.crypto.spec.SecretKeySpec;

/** Uses keys that the app itself never sees. */
public class Safe extends Activity {
    private static final String STORE = "AndroidKeyStore";
    private static final byte[] TEXT = "Zoë".getBytes(StandardCharsets.UTF_8);

    private interface Work {
        Object run() throws Exception;
    }

    private static void log(String text) {
        Log.i("Safe", text);
    }

    /** The result, or the kind of the exception. */
    private static String attempt(Work work) {
        try {
            return String.valueOf(work.run());
        } catch (Exception e) {
            return e.getClass().getSimpleName();
        }
    }

    private static SecretKey newKey(String algorithm, KeyGenParameterSpec spec) throws Exception {
        KeyGenerator generator = KeyGenerator.getInstance(algorithm, STORE);
        generator.init(spec);
        return generator.generateKey();
    }

    private static KeyPair newPair(String algorithm, KeyGenParameterSpec spec) throws Exception {
        KeyPairGenerator generator = KeyPairGenerator.getInstance(algorithm, STORE);
        generator.initialize(spec);
        return generator.generateKeyPair();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        try {
            KeyStore store = KeyStore.getInstance(STORE);
            store.load(null);
            log("empty " + store.size());
            gcm(store);
            cbc();
            mac();
            rsa(store);
            curve(store);
            agree();
            given(store);
            refused();
            log("all " + Collections.list(store.aliases()));
            store.deleteEntry("gcm");
            log("deleted " + store.containsAlias("gcm") + " " + store.getKey("gcm", null) + " " + store.size());
            Kept.ask(this);
        } catch (Throwable t) {
            log("failed " + t);
            Log.e("SafeError", "failed", t);
        }
    }

    private void gcm(KeyStore store) throws Exception {
        int purposes = KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT;
        SecretKey key = newKey("AES", new KeyGenParameterSpec.Builder("gcm", purposes)
                .setBlockModes("GCM").setEncryptionPaddings("NoPadding").build());
        log("key " + key.getAlgorithm() + " " + Arrays.toString(key.getEncoded()) + " " + key.getFormat());
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key);
        cipher.updateAAD(new byte[] {1, 2, 3});
        byte[] secret = cipher.doFinal(TEXT);
        byte[] nonce = cipher.getIV();
        log("gcm " + nonce.length + " " + secret.length);
        SecretKey again = (SecretKey) store.getKey("gcm", null);
        cipher.init(Cipher.DECRYPT_MODE, again, new GCMParameterSpec(128, nonce));
        cipher.updateAAD(new byte[] {1, 2, 3});
        log("text " + new String(cipher.doFinal(secret), StandardCharsets.UTF_8));
        log("other data " + attempt(() -> {
            cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, nonce));
            return cipher.doFinal(secret);
        }));
        log("own nonce " + attempt(() -> {
            cipher.init(Cipher.ENCRYPT_MODE, key, new GCMParameterSpec(128, new byte[12]));
            return "taken";
        }));
        log("other mode " + attempt(() -> {
            Cipher other = Cipher.getInstance("AES/CBC/PKCS7Padding");
            other.init(Cipher.ENCRYPT_MODE, key);
            return "taken";
        }));
    }

    private void cbc() throws Exception {
        int purposes = KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT;
        SecretKey key = newKey("AES", new KeyGenParameterSpec.Builder("cbc", purposes).setKeySize(256)
                .setBlockModes("CBC").setEncryptionPaddings("PKCS7Padding").build());
        Cipher cipher = Cipher.getInstance("AES/CBC/PKCS7Padding");
        cipher.init(Cipher.ENCRYPT_MODE, key);
        byte[] large = new byte[100_000];
        Arrays.fill(large, (byte) 7);
        byte[] secret = cipher.doFinal(large);
        IvParameterSpec nonce = new IvParameterSpec(cipher.getIV());
        cipher.init(Cipher.DECRYPT_MODE, key, nonce);
        log("cbc " + secret.length + " " + Arrays.equals(cipher.doFinal(secret), large));
    }

    private void mac() throws Exception {
        SecretKey key = newKey("HmacSHA256",
                new KeyGenParameterSpec.Builder("mac", KeyProperties.PURPOSE_SIGN).build());
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(key);
        byte[] one = mac.doFinal(TEXT);
        mac.update(TEXT);
        log("mac " + one.length + " " + Arrays.equals(one, mac.doFinal()));
    }

    private void rsa(KeyStore store) throws Exception {
        int purposes = KeyProperties.PURPOSE_SIGN | KeyProperties.PURPOSE_DECRYPT;
        KeyPair pair = newPair("RSA", new KeyGenParameterSpec.Builder("rsa", purposes)
                .setDigests("SHA-256").setSignaturePaddings("PKCS1", "PSS")
                .setEncryptionPaddings("PKCS1Padding", "OAEPPadding").build());
        X509Certificate certificate = (X509Certificate) store.getCertificate("rsa");
        certificate.verify(certificate.getPublicKey());
        log("certificate " + certificate.getSubjectX500Principal() + " " + certificate.getSerialNumber());
        for (String name : new String[] {"SHA256withRSA", "SHA256withRSA/PSS"}) {
            Signature signature = Signature.getInstance(name);
            signature.initSign(pair.getPrivate());
            signature.update(TEXT);
            byte[] signed = signature.sign();
            signature.initVerify(certificate.getPublicKey());
            signature.update(TEXT);
            log(name + " " + signed.length + " " + signature.verify(signed));
        }
        log("SHA512 " + attempt(() -> {
            Signature signature = Signature.getInstance("SHA512withRSA");
            signature.initSign(pair.getPrivate());
            return "taken";
        }));
        Cipher cipher = Cipher.getInstance("RSA/ECB/PKCS1Padding");
        cipher.init(Cipher.ENCRYPT_MODE, certificate.getPublicKey());
        byte[] secret = cipher.doFinal(TEXT);
        cipher.init(Cipher.DECRYPT_MODE, pair.getPrivate());
        log("rsa " + new String(cipher.doFinal(secret), StandardCharsets.UTF_8));
    }

    private void curve(KeyStore store) throws Exception {
        newPair("EC", new KeyGenParameterSpec.Builder("curve", KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1")).setDigests("SHA-256").build());
        PrivateKey key = (PrivateKey) store.getKey("curve", null);
        Signature signature = Signature.getInstance("SHA256withECDSA");
        signature.initSign(key);
        signature.update(TEXT);
        byte[] signed = signature.sign();
        signature.initVerify(store.getCertificate("curve").getPublicKey());
        signature.update(TEXT);
        log("curve " + signature.verify(signed) + " " + key.getEncoded());
        KeyInfo info = KeyFactory.getInstance("EC", STORE).getKeySpec(key, KeyInfo.class);
        log("info " + info.getKeystoreAlias() + " " + info.getKeySize() + " " + info.getOrigin() + " "
                + Arrays.toString(info.getDigests()) + " " + info.isUserAuthenticationRequired());
    }

    private void agree() throws Exception {
        KeyPair own = newPair("EC", new KeyGenParameterSpec.Builder("agree", KeyProperties.PURPOSE_AGREE_KEY)
                .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1")).build());
        KeyPairGenerator generator = KeyPairGenerator.getInstance("EC");
        generator.initialize(new ECGenParameterSpec("secp256r1"));
        KeyPair other = generator.generateKeyPair();
        KeyAgreement here = KeyAgreement.getInstance("ECDH", STORE);
        here.init(own.getPrivate());
        here.doPhase(other.getPublic(), true);
        KeyAgreement there = KeyAgreement.getInstance("ECDH");
        there.init(other.getPrivate());
        there.doPhase(own.getPublic(), true);
        log("agree " + Arrays.equals(here.generateSecret(), there.generateSecret()));
    }

    /** Keys that the app has made itself and gives away. */
    private void given(KeyStore store) throws Exception {
        SecretKeySpec key = new SecretKeySpec(new byte[16], "AES");
        store.setEntry("given", new KeyStore.SecretKeyEntry(key),
                new KeyProtection.Builder(KeyProperties.PURPOSE_ENCRYPT).setBlockModes("ECB")
                        .setEncryptionPaddings("NoPadding").setRandomizedEncryptionRequired(false).build());
        Cipher cipher = Cipher.getInstance("AES/ECB/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, store.getKey("given", null));
        byte[] mine = cipher.doFinal(new byte[16]);
        cipher.init(Cipher.ENCRYPT_MODE, key);
        log("given " + Arrays.equals(mine, cipher.doFinal(new byte[16])) + " " + store.isKeyEntry("given"));
        store.setCertificateEntry("friend", store.getCertificate("curve"));
        log("friend " + store.isCertificateEntry("friend") + " " + store.isKeyEntry("friend"));
    }

    private void refused() {
        KeyGenParameterSpec.Builder curve = new KeyGenParameterSpec.Builder("no", KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1")).setDigests("SHA-256");
        log("strongbox " + attempt(() -> newPair("EC", curve.setIsStrongBoxBacked(true).build())));
        log("lock " + attempt(() -> newPair("EC",
                curve.setIsStrongBoxBacked(false).setUserAuthenticationRequired(true).build())));
    }
}
