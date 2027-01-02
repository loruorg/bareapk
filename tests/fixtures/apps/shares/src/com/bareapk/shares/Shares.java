package com.bareapk.shares;

import android.app.Activity;
import android.app.Application;
import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.service.notification.StatusBarNotification;
import android.util.Log;
import java.util.Arrays;
import java.util.stream.Collectors;

/** What one process copies, shows and plans, the other one sees. */
public class Shares extends Activity {
    static final String STEP = "com.bareapk.shares.STEP";

    private final Handler handler = new Handler(Looper.getMainLooper());

    static void say(String text) {
        Log.i("Shares", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    static String text(ClipboardManager clips) {
        ClipData clip = clips.getPrimaryClip();
        return clip == null ? "nothing" : clip.getItemAt(0).getText().toString();
    }

    static PendingIntent pending(Context context, int flags) {
        Intent intent = new Intent(STEP).setPackage(context.getPackageName()).putExtra("what", "sent");
        return PendingIntent.getBroadcast(context, 1, intent, flags | PendingIntent.FLAG_IMMUTABLE);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        registerReceiver(new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                step(intent.getStringExtra("what"));
            }
        }, new IntentFilter(STEP));
    }

    /** An app has the clipboard only while a person works with it. */
    @Override public void onWindowFocusChanged(boolean has) {
        if (has) ask("listen");
    }

    private void ask(String what) {
        startService(new Intent(this, Far.class).putExtra("what", what).putExtra("pending", pending(this, 0)));
    }

    private void step(String what) {
        JobScheduler jobs = getSystemService(JobScheduler.class);
        switch (what) {
            case "listens":
                ClipboardManager clips = getSystemService(ClipboardManager.class);
                clips.addPrimaryClipChangedListener(new ClipboardManager.OnPrimaryClipChangedListener() {
                    @Override public void onPrimaryClipChanged() {
                        // The news of the first clip can come when the second one is there already.
                        if (!text(clips).equals("two")) return;
                        clips.removePrimaryClipChangedListener(this);
                        say("clip two");
                        ask("show");
                    }
                });
                clips.setPrimaryClip(ClipData.newPlainText("", "one"));
                break;
            case "shown":
                say("shown " + notifications());
                ask("plan");
                break;
            case "sent":
                say("sent, and jobs that wait: " + jobs.getAllPendingJobs().size());
                jobs.cancelAll();
                jobs.schedule(new JobInfo.Builder(5, new ComponentName(this, Work.class)).setMinimumLatency(0).build());
                break;
            case "worked":
                ask("end");
                look();
                break;
        }
    }

    /** The notification of a service goes with its process. Another one stays. */
    private void look() {
        if (notifications().contains("7")) {
            handler.postDelayed(this::look, 50);
        } else {
            say("left " + notifications());
        }
    }

    private String notifications() {
        StatusBarNotification[] all = getSystemService(NotificationManager.class).getActiveNotifications();
        return Arrays.stream(all).sorted((a, b) -> a.getId() - b.getId()).map(one -> {
            boolean isOfService = (one.getNotification().flags & Notification.FLAG_FOREGROUND_SERVICE) != 0;
            return one.getId() + (isOfService ? " of a service" : "");
        }).collect(Collectors.joining(" and "));
    }
}
