package com.bareapk.stores;

import android.app.Application;
import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Log;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Collections;
import java.util.TreeSet;
import javax.crypto.KeyGenerator;

/** What all providers of this app have in common. */
abstract class Base extends ContentProvider {
    static void say(String text) {
        Log.i("Stores", text + ", in " + place());
    }

    static String place() {
        return Application.getProcessName().replace("com.bareapk.", "");
    }

    static Uri uri(String authority) {
        return Uri.parse("content://com.bareapk.stores." + authority + "/notes");
    }

    static Bundle text(String text) {
        Bundle out = new Bundle();
        out.putString("text", text);
        return out;
    }

    /** Makes a key that the system keeps, and gives the names of all keys of the app. */
    static String keys(String added) {
        try {
            if (added != null) {
                KeyGenerator maker = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
                maker.init(new KeyGenParameterSpec.Builder(added, KeyProperties.PURPOSE_ENCRYPT).build());
                maker.generateKey();
            }
            KeyStore store = KeyStore.getInstance("AndroidKeyStore");
            store.load(null);
            return String.join(" ", new TreeSet<>(Collections.list(store.aliases())));
        } catch (GeneralSecurityException | IOException e) {
            return "failed " + e;
        }
    }

    @Override public boolean onCreate() {
        say("made " + getClass().getSimpleName());
        return true;
    }

    @Override public Cursor query(Uri uri, String[] columns, String where, String[] values, String order) {
        return null;
    }

    @Override public Uri insert(Uri uri, ContentValues values) {
        return null;
    }

    @Override public int update(Uri uri, ContentValues values, String where, String[] arguments) {
        return 0;
    }

    @Override public int delete(Uri uri, String where, String[] arguments) {
        return 0;
    }

    @Override public String getType(Uri uri) {
        return "vnd.android.cursor.dir/note";
    }
}
