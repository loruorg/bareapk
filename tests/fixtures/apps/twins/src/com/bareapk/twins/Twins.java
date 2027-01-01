package com.bareapk.twins;

import static com.bareapk.twins.Both.say;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.Intent;
import android.os.Bundle;
import android.os.Debug;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import java.io.File;
import java.nio.file.Files;
import java.util.TreeSet;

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
        say("nothing to stop " + stopService(new Intent(this, Other.class)));
        Doors.open(this);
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
            if (text.startsWith("number ")) {
                int number = Integer.parseInt(text.substring(7));
                say("sees " + processes(number));
                if (round == 3) {
                    say("memory " + memory(number));
                    kill(number);
                }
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
            // The third process writes the setting and ends.
            Watcher.watch(this, "from_stays", "twins", this::whenAlone);
            startService(new Intent(this, Stays.class));
        }
    }

    private void whenAlone() {
        if (getSystemService(ActivityManager.class).getRunningAppProcesses().size() > 1) {
            handler.postDelayed(this::whenAlone, 50);
        } else {
            send(3);
        }
    }

    private String processes(int other) {
        TreeSet<String> all = new TreeSet<>();
        for (ActivityManager.RunningAppProcessInfo info : getSystemService(ActivityManager.class).getRunningAppProcesses()) {
            String whose = info.pid == Process.myPid() ? " own" : info.pid == other ? " other" : " unknown";
            all.add(info.processName.replace("com.bareapk.", "") + whose + " " + info.importance + " " + info.pkgList[0]);
        }
        return all.toString();
    }

    /** Each has a part of its own, and both are larger than that. */
    private String memory(int other) {
        StringBuilder out = new StringBuilder();
        for (Debug.MemoryInfo info : getSystemService(ActivityManager.class).getProcessMemoryInfo(new int[] {Process.myPid(), other, 1})) {
            int all = info.getTotalPss(), alone = info.getTotalPrivateDirty();
            out.append(info.dalvikPss > 0).append(alone > 0 && alone < all).append(all > 0).append(' ');
        }
        return out.toString().trim();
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
            say("killed by its number, " + OsConstants.errnoName(e.errno) + ", sees " + processes(number));
            send(4);
        }
    }
}
