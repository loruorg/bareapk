package com.bareapk.stores;

import static com.bareapk.stores.Base.say;
import static com.bareapk.stores.Base.uri;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.database.ContentObserver;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.util.stream.Collectors;

/** Uses providers that live in other processes. */
public class Stores extends Activity {
    private ContentResolver resolver;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        resolver = getContentResolver();
        resolver.registerContentObserver(uri("far"), true, new ContentObserver(new Handler(Looper.getMainLooper())) {
            @Override public void onChange(boolean self, Uri changed) {
                say("heard of " + changed.getPath());
                next();
            }
        });
        say("type " + resolver.getType(uri("far")));
        say("before: " + notes("far"));
        say("added " + add("milk"));
    }

    private Uri add(String text) {
        ContentValues values = new ContentValues();
        values.put("text", text);
        return resolver.insert(uri("far"), values);
    }

    private String notes(String authority) {
        try (Cursor all = resolver.query(uri(authority), null, null, null, null)) {
            StringBuilder out = new StringBuilder().append(all.getCount());
            while (all.moveToNext()) out.append(" ").append(all.getString(1));
            return out.toString();
        }
    }

    private void next() {
        say("now: " + notes("second"));
        try (OutputStream out = resolver.openOutputStream(uri("far"), "wt")) {
            out.write("from here".getBytes());
        } catch (IOException e) {
            say("failed " + e);
        }
        say("file: " + read(uri("far")));
        say("shared file: " + read(Uri.parse(far("share", null))));
        // Each process changes the keys after the other one has read them.
        say("keys: " + Base.keys("first"));
        say("keys there: " + far("key", "second"));
        say("keys: " + Base.keys("third"));
        say(far("ask", null));
        say(far("every", null));
        say(resolver.call(uri("every"), "say", null, null).getString("text"));
        resolver.call(uri("far"), "end", null, null);
        // The process is gone after a moment, and the next use starts it again.
        new Handler(Looper.getMainLooper()).postDelayed(() -> {
            say("after its end: " + notes("far"));
            say("keys there: " + far("key", null));
        }, 1000);
    }

    private String far(String method, String argument) {
        return resolver.call(uri("far"), method, argument, null).getString("text");
    }

    private String read(Uri uri) {
        try (BufferedReader in = new BufferedReader(new InputStreamReader(resolver.openInputStream(uri)))) {
            return in.lines().collect(Collectors.joining());
        } catch (IOException e) {
            return "failed " + e;
        }
    }
}
