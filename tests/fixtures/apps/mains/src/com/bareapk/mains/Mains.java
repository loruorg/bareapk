package com.bareapk.mains;

import android.app.Activity;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import android.view.KeyEvent;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;

/** Starts a program of Java as a process of its own, and hears the keys that another one presses. */
public class Mains extends Activity {
    static boolean wasHere;

    static void say(String text) {
        Log.i("Mains", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        wasHere = true;
        say("the app is there");
        new Thread(this::run).start();
    }

    private void run() {
        ProcessBuilder command = new ProcessBuilder("app_process", "/", Tool.class.getName(), "who", String.valueOf(Process.myUid()));
        command.environment().put("CLASSPATH", getPackageCodePath());
        command.redirectErrorStream(true);
        try {
            java.lang.Process process = command.start();
            process.getOutputStream().close();
            say("its own program says " + text(process.getInputStream()) + ", code " + process.waitFor());
        } catch (IOException | InterruptedException e) {
            say("its own program is lost, " + e);
        }
    }

    private static String text(InputStream from) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        for (int b = from.read(); b >= 0; b = from.read()) out.write(b);
        return out.toString("UTF-8").trim();
    }

    @Override public boolean onKeyDown(int code, KeyEvent event) {
        // An app has no right to see the screen. The system does not say so, and the listener waits in vain.
        say("key " + KeyEvent.keyCodeToString(code) + ", " + Tool.picture());
        return true;
    }
}
