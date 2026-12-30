package com.bareapk.parts;

import android.app.Activity;
import android.app.AlarmManager;
import android.app.PendingIntent;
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
import android.os.BatteryManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;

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
            startActivity(new Intent(this, Single.class));
        } else if (resumed == 3) {
            handler.post(this::services);
        }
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

    private void services() {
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
        IntentFilter filter = new IntentFilter(PING);
        filter.setPriority(9);
        registerReceiver(pings, filter, RECEIVER_NOT_EXPORTED);
        sendBroadcast(new Intent(PING).setPackage(getPackageName()).putExtra("text", "plain"));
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
        Say.it("clip " + clipboard.getPrimaryClip().getItemAt(0).getText() + " " + clipboard.hasPrimaryClip());
        SharedPreferences preferences = getSharedPreferences("numbers", MODE_PRIVATE);
        preferences.edit().putInt("n", 5).putString("s", "\u00fc<&>").commit();
        Say.it("preferences " + preferences.getAll().size() + " " + preferences.getString("s", ""));
        Say.it("file " + new java.io.File(getDataDir(), "shared_prefs/numbers.xml").exists());
        Say.it("permission " + (checkSelfPermission("android.permission.INTERNET")
                == PackageManager.PERMISSION_GRANTED));
        finish();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        Say.it("steps onDestroy");
    }
}
