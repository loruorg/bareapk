package com.bareapk.lights;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Parcel;
import android.os.RemoteException;
import android.util.Log;

/** Switches services off while it holds them. Their connections end for good then, and the app has to bind again. */
public class Lights extends Activity {
    private class Light implements ServiceConnection {
        private final Class<?> service;
        private Runnable next;

        Light(Class<?> service) {
            this.service = service;
        }

        boolean bind(Runnable then) {
            next = then;
            return bindService(new Intent(Lights.this, service), this, BIND_AUTO_CREATE);
        }

        void turn(boolean on, Runnable then) {
            next = then;
            int state = on ? PackageManager.COMPONENT_ENABLED_STATE_DEFAULT : PackageManager.COMPONENT_ENABLED_STATE_DISABLED;
            getPackageManager().setComponentEnabledSetting(new ComponentName(Lights.this, service), state, PackageManager.DONT_KILL_APP);
        }

        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            say(service.getSimpleName() + " shines in " + place(binder));
            next.run();
        }

        @Override public void onServiceDisconnected(ComponentName name) {
            say(service.getSimpleName() + " is lost");
        }

        @Override public void onBindingDied(ComponentName name) {
            unbindService(this);
            say(service.getSimpleName() + " does not come back, bound again: " + bind(next));
            unbindService(this);
            next.run();
        }
    }

    private final Light lamp = new Light(Lamp.class);
    private final Light lantern = new Light(Lantern.class);

    private static void say(String text) {
        Log.i("Lights", text);
    }

    private static String place(IBinder binder) {
        Parcel question = Parcel.obtain();
        Parcel answer = Parcel.obtain();
        try {
            binder.transact(IBinder.FIRST_CALL_TRANSACTION, question, answer, 0);
            return answer.readString();
        } catch (RemoteException e) {
            throw new IllegalStateException(e);
        } finally {
            question.recycle();
            answer.recycle();
        }
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        lamp.bind(() -> lantern.bind(() -> lamp.turn(false, () -> lantern.turn(false, this::again))));
    }

    private void again() {
        lamp.turn(true, null);
        lantern.turn(true, null);
        say("bound: " + lantern.bind(() -> lamp.bind(() -> say("all shine"))));
    }
}
