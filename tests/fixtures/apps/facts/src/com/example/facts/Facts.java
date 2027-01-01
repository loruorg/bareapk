package com.example.facts;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.List;

/**
 * Asks for each fact about the phone in every way that an app has, and writes all answers to a file. An app that checks its
 * phone does the same, so each fact must have one answer. The log names those with more than one.
 */
public class Facts extends Activity {
    static final String TAG = "Facts";

    private boolean isListening;

    private interface Part {
        void ask() throws Exception;
    }

    @Override
    public void onAttachedToWindow() {
        super.onAttachedToWindow();
        new Thread(this::ask, "facts").start();
    }

    /** Somebody has changed the phone, and wants the answers again. */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        new Thread(this::ask, "facts").start();
    }

    @Override
    public void onConfigurationChanged(Configuration now) {
        super.onConfigurationChanged(now);
        Log.i(TAG, "heard configuration " + now.getLocales().toLanguageTags() + " " + now.mcc + "-" + now.mnc + " " + now.fontScale);
    }

    /** What else there is to read. */
    void askMore(Table table) {}

    /** What each process of the app can ask. */
    static void askShared(Table table, Context context) {
        run("phone", () -> Phone.ask(table));
        run("hardware", () -> Hardware.ask(table, context));
        run("power", () -> Power.ask(table, context));
        run("network", () -> Net.ask(table, context));
        run("around", () -> Around.ask(table, context));
        run("sensors", () -> Sensors.ask(table, context));
        run("cameras", () -> Cameras.ask(table, context));
        run("sound", () -> Sound.ask(table, context));
        run("saved", () -> Saved.ask(table, context));
    }

    private static void run(String name, Part part) {
        try {
            part.ask();
        } catch (Throwable t) {
            Log.i(TAG, name + " failed: " + t);
        }
    }

    private synchronized void ask() {
        Table table = new Table();
        Ways.forget();
        askShared(table, this);
        run("graphics", () -> Graphics.ask(table, this));
        run("screen", () -> Screen.ask(table, this));
        run("codecs", () -> Codecs.ask(table));
        run("page", () -> Page.ask(table, this));
        run("processes", () -> Beside.ask(table, this));
        run("more", () -> askMore(table));
        List<String> red = table.red();
        red.forEach(one -> Log.i(TAG, "more than one answer: " + one));
        run("file", () -> {
            File out = new File(getExternalFilesDir(null), "facts.jsonl");
            try (OutputStream to = new FileOutputStream(out)) {
                to.write(table.lines().getBytes(StandardCharsets.UTF_8));
            }
        });
        if (!isListening) {
            isListening = true;
            run("heard", () -> runOnUiThread(() -> Heard.listen(this)));
        }
        Log.i(TAG, "done");
    }
}
