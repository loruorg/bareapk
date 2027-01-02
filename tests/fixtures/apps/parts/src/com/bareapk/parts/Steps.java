package com.bareapk.parts;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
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
import android.content.ServiceConnection;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.database.ContentObserver;
import android.media.AudioManager;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Bundle;
import android.os.Debug;
import android.os.Environment;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PersistableBundle;
import android.os.Process;
import android.os.SystemClock;
import android.webkit.MimeTypeMap;
import java.nio.charset.Charset;
import java.util.Map;

/** Uses one part of the system after the other, and says what happened. */
public final class Steps extends Activity {
    static final String PING = "com.bareapk.parts.PING";

    private final Handler handler = new Handler(Looper.getMainLooper());
    private int resumed;

    private final ServiceConnection connection = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder binder) {
            Counter.Local local = (Counter.Local) binder;
            Say.it("connected " + name.getShortClassName() + " " + local.next() + " " + local.next());
            unbindService(this);
            handler.post(Steps.this::stopStarted);
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            Say.it("disconnected");
        }
    };

    /** Does not start the service, and hears of it when somebody else does. */
    private final ServiceConnection idle = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder binder) {
            Say.it("idle connected " + name.getShortClassName());
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            Say.it("idle disconnected");
            unbindService(this);
        }
    };

    private final BroadcastReceiver pings = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            Say.it("own receiver " + intent.getStringExtra("text") + " ordered " + isOrderedBroadcast());
            if (isOrderedBroadcast()) {
                setResultData(getResultData() + "+own");
            }
        }
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Say.it("steps onCreate " + (state == null));
    }

    @Override
    protected void onResume() {
        super.onResume();
        Say.it("steps onResume " + ++resumed);
        if (resumed == 1) {
            startActivityForResult(new Intent(this, Answer.class).putExtra("question", 21), 7);
        } else if (resumed == 2) {
            // By its other name. It starts itself again by its own one.
            startActivity(new Intent().setClassName(this, "com.bareapk.parts.Also"));
        } else if (resumed == 3) {
            handler.post(this::services);
        } else if (resumed == 5) {
            page();
        } else if (resumed == 6) {
            goOn();
        }
    }

    private boolean isBack;

    @Override
    public void onBackPressed() {
        isBack = true;
        goOn();
    }

    /** The key brings the person back from the other program, and the app gets it too. Which of both comes first is not fixed. */
    private void goOn() {
        if (isBack && resumed == 6) {
            Say.it("steps back");
            page();
            handler.post(this::finish);
        }
    }

    /** Another program shows a page, and the app goes on when a person touches it. */
    private void page() {
        Say.it("page");
        startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("https://bareapk.com/")));
    }

    @Override
    protected void onPause() {
        super.onPause();
        Say.it("steps onPause");
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        Say.it("result " + request + " " + result + " " + data.getIntExtra("answer", 0));
    }

    /** Every service that the device lists can be used. */
    private static String missingServices() {
        StringBuilder out = new StringBuilder();
        try {
            Class<?> manager = Class.forName("android.os.ServiceManager");
            for (String name : (String[]) manager.getMethod("listServices").invoke(null)) {
                if (manager.getMethod("getService", String.class).invoke(null, name) == null) {
                    out.append(' ').append(name);
                }
            }
        } catch (ReflectiveOperationException e) {
            out.append(' ').append(e.getCause() == null ? e : e.getCause());
        }
        return out.toString();
    }

    private void services() {
        Say.it("services missing" + missingServices());
        MimeTypeMap types = MimeTypeMap.getSingleton();
        Say.it("types " + types.getMimeTypeFromExtension("wav") + " " + types.getMimeTypeFromExtension("png") + " "
                + types.getExtensionFromMimeType("audio/mpeg"));
        Map<String, Charset> charsets = Charset.availableCharsets();
        Say.it("charsets " + (charsets.size() > 100) + " " + charsets.containsKey("windows-1252"));
        long before = SystemClock.uptimeMillis();
        Uri far = Uri.parse("content://com.bareapk.parts.far/one");
        Say.it("far " + getContentResolver().getType(far) + " " + getContentResolver().getType(far));
        Say.it("far soon " + (SystemClock.uptimeMillis() - before < 5000));
        Say.it("waits " + bindService(new Intent(this, Counter.class), idle, 0));
        ComponentName name = startService(new Intent(this, Counter.class).putExtra("text", "one"));
        Say.it("started " + name.getShortClassName());
        startService(new Intent(this, Counter.class).putExtra("text", "two"));
        Say.it("bound " + bindService(new Intent(this, Counter.class), connection, BIND_AUTO_CREATE));
    }

    private void stopStarted() {
        Say.it("stopped " + stopService(new Intent(this, Counter.class)));
        handler.post(this::broadcasts);
    }

    private void broadcasts() {
        Intent battery = registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        Say.it("battery " + battery.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) + " of "
                + battery.getIntExtra(BatteryManager.EXTRA_SCALE, -1));
        ActivityManager manager = getSystemService(ActivityManager.class);
        Debug.MemoryInfo memory = manager.getProcessMemoryInfo(new int[] {Process.myPid()})[0];
        Say.it("memory " + (memory.dalvikPss > 0) + " " + (memory.getTotalPss() > memory.dalvikPss) + " "
                + (memory.getTotalPss() < 1 << 20));
        IntentFilter filter = new IntentFilter(PING);
        filter.setPriority(9);
        registerReceiver(pings, filter, RECEIVER_NOT_EXPORTED);
        sendBroadcast(new Intent(PING).setPackage(getPackageName()).putExtra("text", "plain"));
        // Nobody hears this: one receiver is not exported, and the manifest hears only what names the app.
        sendBroadcast(new Intent(PING).putExtra("text", "open"));
        Intent ordered = new Intent(PING).setPackage(getPackageName()).putExtra("text", "ordered");
        sendOrderedBroadcast(ordered, null, new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                Say.it("last receiver " + getResultCode() + " " + getResultData());
                handler.post(Steps.this::pending);
            }
        }, null, 3, "start", null);
    }

    private void pending() {
        unregisterReceiver(pings);
        int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE;
        Intent base = new Intent(this, Declared.class).putExtra("text", "pending");
        PendingIntent first = PendingIntent.getBroadcast(this, 1, base, flags);
        PendingIntent same = PendingIntent.getBroadcast(this, 1, base, flags);
        PendingIntent other = PendingIntent.getBroadcast(this, 2, base, flags);
        PendingIntent none = PendingIntent.getBroadcast(this, 3, base, PendingIntent.FLAG_NO_CREATE | flags);
        Say.it("pending " + first.equals(same) + " " + first.equals(other) + " " + (none == null) + " "
                + first.getCreatorPackage());
        try {
            first.send(this, 0, new Intent().putExtra("text", "filled"));
            first.cancel();
            first.send();
        } catch (PendingIntent.CanceledException e) {
            Say.it("canceled");
        }
        AlarmManager alarms = getSystemService(AlarmManager.class);
        long start = SystemClock.elapsedRealtime();
        alarms.set(AlarmManager.ELAPSED_REALTIME, start + 50, "test", () -> {
            Say.it("alarm " + (SystemClock.elapsedRealtime() - start >= 50));
            storage();
        }, handler);
    }

    private void storage() {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        clipboard.setPrimaryClip(ClipData.newPlainText("label", "copied"));
        Say.it("clip " + clipboard.getPrimaryClip().getItemAt(0).getText() + " " + clipboard.hasPrimaryClip() + " "
                + (clipboard.getPrimaryClipDescription().getTimestamp() > 0));
        SharedPreferences preferences = getSharedPreferences("numbers", MODE_PRIVATE);
        preferences.edit().putInt("n", 5).putString("s", "\u00fc<&>").commit();
        Say.it("preferences " + preferences.getAll().size() + " " + preferences.getString("s", ""));
        Say.it("file " + new java.io.File(getDataDir(), "shared_prefs/numbers.xml").exists());
        Say.it("permission " + (checkSelfPermission("android.permission.INTERNET")
                == PackageManager.PERMISSION_GRANTED));
        try {
            Say.it("serial " + android.os.Build.getSerial());
        } catch (SecurityException e) {
            Say.it(e.getMessage());
        }
        shared();
    }

    private void shared() {
        java.io.File folder = getExternalFilesDir("notes");
        Say.it("shared " + folder + " " + folder.isDirectory() + " " + Environment.getExternalStorageState());
        Uri list = Uri.parse("content://com.bareapk.parts/list");
        ContentObserver observer = new ContentObserver(handler) {
            @Override
            public void onChange(boolean own, Uri uri) {
                Say.it("changed " + uri);
                getContentResolver().unregisterContentObserver(this);
                getContentResolver().notifyChange(list, null);
                handler.post(Steps.this::sound);
            }
        };
        getContentResolver().registerContentObserver(list, true, observer);
        getContentResolver().notifyChange(Uri.withAppendedPath(list, "5"), null);
        getContentResolver().notifyChange(Uri.parse("content://com.bareapk.parts/other"), null);
    }

    private void sound() {
        AudioManager audio = getSystemService(AudioManager.class);
        audio.setStreamVolume(AudioManager.STREAM_MUSIC, 99, 0);
        Say.it("volume " + audio.getStreamVolume(AudioManager.STREAM_MUSIC) + " of "
                + audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC));
        AudioManager.OnAudioFocusChangeListener first = change -> {
            Say.it("focus of first " + change);
            if (change == AudioManager.AUDIOFOCUS_GAIN) handler.post(this::notifications);
        };
        AudioManager.OnAudioFocusChangeListener second = change -> Say.it("focus of second " + change);
        audio.requestAudioFocus(first, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN);
        audio.requestAudioFocus(second, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN_TRANSIENT);
        audio.abandonAudioFocus(second);
    }

    private void notifications() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        NotificationChannel channel =
                new NotificationChannel("news", "News", NotificationManager.IMPORTANCE_LOW);
        manager.createNotificationChannel(channel);
        channel.setName("Other news");
        channel.setImportance(NotificationManager.IMPORTANCE_HIGH);
        manager.createNotificationChannel(channel);
        NotificationChannel known = manager.getNotificationChannel("news");
        Say.it("channel " + known.getName() + " " + known.getImportance() + " "
                + manager.getNotificationChannels().size());
        Notification notification = new Notification.Builder(this, "news")
                .setSmallIcon(android.R.drawable.ic_dialog_info).setContentTitle("Title").setContentText("Text")
                .build();
        manager.notify(1, notification);
        manager.notify("tag", 1, notification);
        manager.notify(1, notification);
        Say.it("notifications " + manager.getActiveNotifications().length + " " + manager.areNotificationsEnabled());
        manager.cancel(1);
        Say.it("notifications " + manager.getActiveNotifications()[0].getTag());
        manager.cancelAll();
        startForegroundService(new Intent(this, Front.class));
        whenThereAre(1, () -> {
            boolean isOngoing = manager.getActiveNotifications()[0].isOngoing();
            Say.it("in front " + manager.getActiveNotifications()[0].getId() + " " + isOngoing);
            // Only the service can take it away.
            manager.cancel(Front.ID);
            manager.cancelAll();
            handler.postDelayed(() -> {
                Say.it("in front " + manager.getActiveNotifications().length);
                stopService(new Intent(this, Front.class));
                whenThereAre(0, () -> {
                    Say.it("in front no more");
                    jobs();
                });
            }, 50);
        });
    }

    /** The system shows and removes the notification of a service in its own time. */
    private void whenThereAre(int count, Runnable next) {
        if (getSystemService(NotificationManager.class).getActiveNotifications().length == count) {
            next.run();
        } else {
            handler.postDelayed(() -> whenThereAre(count, next), 10);
        }
    }

    private void jobs() {
        JobScheduler scheduler = getSystemService(JobScheduler.class);
        PersistableBundle extras = new PersistableBundle();
        extras.putString("text", "hello");
        Work.whenDone = () -> handler.post(() -> {
            Say.it("jobs left " + scheduler.getAllPendingJobs().size());
            watch(scheduler, 2);
        });
        JobInfo job = new JobInfo.Builder(4, new ComponentName(this, Work.class))
                .setExtras(extras).setMinimumLatency(20).build();
        Say.it("scheduled " + scheduler.schedule(job) + " " + scheduler.getAllPendingJobs().size());
    }

    /** A job that waits for a change runs once for several of them, and not before. An app may ask for such a job again and again. */
    private void watch(JobScheduler scheduler, int times) {
        PersistableBundle extras = new PersistableBundle();
        extras.putString("text", "saw a change");
        Work.whenDone = () -> handler.post(() -> {
            Say.it("jobs left " + scheduler.getAllPendingJobs().size());
            if (times > 1) watch(scheduler, times - 1);
            else requestPermissions(new String[] {"android.permission.CAMERA", "android.permission.RECORD_AUDIO"}, 5);
        });
        Uri notes = Uri.parse("content://com.bareapk.parts.far/notes");
        scheduler.schedule(new JobInfo.Builder(6, new ComponentName(this, Work.class)).setExtras(extras)
                .addTriggerContentUri(new JobInfo.TriggerContentUri(notes, JobInfo.TriggerContentUri.FLAG_NOTIFY_FOR_DESCENDANTS))
                .setTriggerContentUpdateDelay(500).build());
        handler.postDelayed(() -> {
            Say.it("nothing has changed, jobs " + scheduler.getAllPendingJobs().size());
            getContentResolver().notifyChange(Uri.withAppendedPath(notes, "1"), null);
            getContentResolver().notifyChange(Uri.withAppendedPath(notes, "2"), null);
            getContentResolver().notifyChange(Uri.parse("content://com.bareapk.parts.far/books"), null);
        }, 200);
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] names, int[] results) {
        Say.it("permissions " + request + " " + String.join(" ", names) + " " + results[0] + " " + results[1]);
        handler.post(this::page);
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        Say.it("steps onDestroy");
    }
}
