package com.bareapk.rooms;

import static com.bareapk.rooms.House.say;

import android.app.Activity;
import android.app.ActivityManager;
import android.graphics.Color;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.system.ErrnoException;
import android.system.Os;
import android.view.Gravity;
import android.widget.TextView;
import java.util.List;

/** Shows the window of the other process behind its own text. */
public class Glass extends Activity {
    private static int opened;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView view = new TextView(this);
        view.setText("glass");
        view.setTextColor(Color.RED);
        view.setGravity(Gravity.CENTER);
        setContentView(view);
    }

    @Override public void onWindowFocusChanged(boolean has) {
        if (!has) return;
        say("glass is ready in " + House.shortName() + ", number " + ++opened);
        int pid = getIntent().getIntExtra("pid", 0);
        if (pid != 0) look(pid);
    }

    /** Waits until the process that has opened this one is gone. */
    private void look(int pid) {
        try {
            Os.kill(pid, 0);
            new Handler(Looper.getMainLooper()).postDelayed(() -> look(pid), 50);
        } catch (ErrnoException e) {
            List<ActivityManager.RunningAppProcessInfo> all = getSystemService(ActivityManager.class).getRunningAppProcesses();
            say("glass is alone, " + all.size() + " process, " + all.get(0).processName + ", task root " + isTaskRoot());
            listen(-1);
        }
    }

    /** Waits until nobody writes any more. */
    private void listen(long before) {
        long now = getFileStreamPath("noise").length();
        if (now == before) {
            say("the hall is silent");
        } else {
            new Handler(Looper.getMainLooper()).postDelayed(() -> listen(now), 200);
        }
    }
}
