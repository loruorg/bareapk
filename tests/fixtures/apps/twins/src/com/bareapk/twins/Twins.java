package com.bareapk.twins;

import static com.bareapk.twins.Both.say;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import java.io.File;
import java.nio.file.Files;

/** Starts a service in another process again and again. That process ends itself two times, and then the app ends it. At last it ends the app. */
public class Twins extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private File note;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        note = new File(getFilesDir(), "note");
        note.delete();
        if (getIntent().getBooleanExtra("again", false)) {
            say("starts again, count " + Both.count);
            send(5);
            return;
        }
        Both.count = 10;
        send(1);
    }

    private void send(int round) {
        Intent intent = new Intent(this, Other.class).putExtra("round", round).putExtra("pid", Process.myPid());
        say("round " + round + " starts " + startService(intent).getShortClassName());
        handler.postDelayed(() -> look(round), 50);
    }

    /** The files are the same for both. */
    private void look(int round) {
        try {
            String text = note.exists() ? new String(Files.readAllBytes(note.toPath())) : "";
            if (text.startsWith("number ") && round == 3) {
                kill(Integer.parseInt(text.substring(7)));
                return;
            }
            if (!text.equals("end " + round)) {
                handler.postDelayed(() -> look(round), 50);
                return;
            }
        } catch (Exception e) {
            say("lost " + e);
        }
        say("round " + round + " is over, count " + Both.count + " in " + Both.shortName());
        // The other process needs a moment for its end.
        if (round == 1) {
            handler.postDelayed(() -> send(2), 1000);
        } else {
            // It goes on when the third process has written the setting.
            Watcher.watch(this, "from_stays", "twins", () -> send(3));
            startService(new Intent(this, Stays.class));
        }
    }

    /** Ends the other process from here. The next one stays until the app is stopped. */
    private void kill(int number) {
        note.delete();
        Process.killProcess(number);
        handler.postDelayed(() -> gone(number), 50);
    }

    private void gone(int number) {
        try {
            Os.kill(number, 0);
            handler.postDelayed(() -> gone(number), 50);
        } catch (ErrnoException e) {
            say("killed by its number, " + OsConstants.errnoName(e.errno));
            send(4);
        }
    }
}
