package com.bareapk.mirrors;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Parcel;
import android.os.RemoteException;
import android.util.Log;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.Map;

/** All processes of an app see one phone, also after a change. */
public class Mirrors extends Activity {
    /** A process hears of a change a moment later than another one. */
    private static final int TRIES = 100;
    private final Map<String, IBinder> others = new LinkedHashMap<>();
    private final Handler handler = new Handler(Looper.getMainLooper());

    private static void say(String text) {
        Log.i("Mirrors", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        bind(Beside.class, () -> bind(Alone.class, () -> {
            Facts.of(this).forEach((name, value) -> say(name + ": " + value));
            compare(() -> {
                IntentFilter zone = new IntentFilter(Intent.ACTION_TIMEZONE_CHANGED);
                registerReceiver(new BroadcastReceiver() {
                    @Override public void onReceive(Context context, Intent intent) {
                        Map<String, String> now = Facts.of(Mirrors.this);
                        say("now " + now.get("region") + ", " + now.get("battery") + ", " + now.get("sim") + ", " + now.get("setting"));
                        compare(() -> say("end"));
                    }
                }, zone);
                say("waits");
            });
        }));
    }

    private void bind(Class<?> service, Runnable then) {
        bindService(new Intent(this, service), new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName name, IBinder binder) {
                others.put(service.getSimpleName(), binder);
                then.run();
            }

            @Override public void onServiceDisconnected(ComponentName name) {
                say(service.getSimpleName() + " is gone");
            }
        }, BIND_AUTO_CREATE);
    }

    private void compare(Runnable then) {
        others.forEach((name, binder) -> {
            Map<String, String> theirs = Map.of(), different = Map.of();
            for (int i = 0; i < TRIES; i++) {
                theirs = ask(binder);
                different = new HashMap<>(theirs);
                different.entrySet().removeAll(Facts.of(this).entrySet());
                if (different.isEmpty()) break;
                android.os.SystemClock.sleep(50);
            }
            say(name + " sees the same in " + (theirs.size() - different.size()) + " of " + theirs.size());
            different.forEach((fact, value) -> say("but " + fact + ": " + value));
        });
        handler.post(then);
    }

    @SuppressWarnings("unchecked")
    private static Map<String, String> ask(IBinder binder) {
        Parcel question = Parcel.obtain();
        Parcel answer = Parcel.obtain();
        Map<String, String> out = new LinkedHashMap<>();
        try {
            binder.transact(IBinder.FIRST_CALL_TRANSACTION, question, answer, 0);
            answer.readMap(out, Mirrors.class.getClassLoader());
            return out;
        } catch (RemoteException e) {
            throw new IllegalStateException(e);
        } finally {
            question.recycle();
            answer.recycle();
        }
    }
}
