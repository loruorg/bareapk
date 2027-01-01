package com.bareapk.twins;

import static com.bareapk.twins.Both.say;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import java.io.File;
import java.nio.file.Files;

/** Starts a service in another process two times. That process ends itself after each one. */
public class Twins extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private File note;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        note = new File(getFilesDir(), "note");
        note.delete();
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
            Watcher.watch(this, "from_stays", "twins");
            startService(new Intent(this, Stays.class));
        }
    }
}
