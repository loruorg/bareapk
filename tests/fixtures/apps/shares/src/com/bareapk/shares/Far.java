package com.bareapk.shares;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;

/** The second process. It uses the same clipboard, notifications, alarms and jobs as the first one. */
public class Far extends Service {
    private final Handler handler = new Handler(Looper.getMainLooper());

    static void tell(Context context, String what) {
        context.sendBroadcast(new Intent(Shares.STEP).setPackage(context.getPackageName()).putExtra("what", what));
    }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        switch (intent.getStringExtra("what")) {
            case "listen": listen(); break;
            case "show": show(); break;
            case "plan": plan(intent.getParcelableExtra("pending")); break;
            // After the end of this start, so that the system does not repeat it.
            case "end": handler.post(() -> Process.killProcess(Process.myPid())); break;
        }
        return START_NOT_STICKY;
    }

    private void listen() {
        ClipboardManager clips = getSystemService(ClipboardManager.class);
        clips.addPrimaryClipChangedListener(() -> {
            String text = Shares.text(clips);
            if (!text.equals("one")) return;
            Shares.say("clip " + text);
            clips.setPrimaryClip(ClipData.newPlainText("", "two"));
        });
        tell(this, "listens");
    }

    private Notification.Builder builder() {
        return new Notification.Builder(this, "talk").setSmallIcon(android.R.drawable.ic_dialog_info);
    }

    private void show() {
        NotificationManager all = getSystemService(NotificationManager.class);
        all.createNotificationChannel(new NotificationChannel("talk", "Talk", NotificationManager.IMPORTANCE_LOW));
        startForeground(7, builder().build());
        all.notify(8, builder().build());
        tell(this, "shown");
    }

    private void plan(PendingIntent given) {
        PendingIntent own = Shares.pending(this, PendingIntent.FLAG_NO_CREATE);
        Shares.say("the same intent " + given.equals(own));
        AlarmManager alarms = getSystemService(AlarmManager.class);
        alarms.set(AlarmManager.ELAPSED_REALTIME, SystemClock.elapsedRealtime() + 100, "far", () -> {
            Shares.say("alarm");
            JobScheduler jobs = getSystemService(JobScheduler.class);
            ComponentName work = new ComponentName(this, Work.class);
            jobs.schedule(new JobInfo.Builder(4, work).setMinimumLatency(3_600_000).build());
            alarms.set(AlarmManager.ELAPSED_REALTIME, SystemClock.elapsedRealtime() + 100, own);
        }, handler);
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
