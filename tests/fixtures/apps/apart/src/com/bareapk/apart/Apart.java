package com.bareapk.apart;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.RemoteException;
import java.io.File;

/**
 * Starts a service with machine code in another process. The second time it crashes there, and later the process ends by
 * itself. With `beside` it takes the other service.
 */
public class Apart extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private Class<?> service;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        service = getIntent().getBooleanExtra("beside", false) ? Beside.class : Far.class;
        for (String name : new String[] {"1", "2", "Again"}) note(name).delete();
        send(1);
    }

    private File note(String name) {
        return new File(getFilesDir(), "round" + name);
    }

    private void send(int round) {
        Code.say("app");
        startService(new Intent(this, service).putExtra("round", round));
        look(round == 1 ? "1" : "Again");
    }

    private void look(String name) {
        if (!note(name).exists()) {
            handler.postDelayed(() -> look(name), 50);
        } else if (name.equals("1")) {
            send(2);
        } else {
            Code.say("app after the crash");
            leave(3);
        }
    }

    /** Lets the other process end by itself, and waits for that. */
    private void leave(int round) {
        bindService(new Intent(this, service), new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName component, IBinder service) {
                try {
                    service.linkToDeath(() -> handler.post(() -> gone(this, round)), 0);
                } catch (RemoteException e) {
                    throw new IllegalStateException(e);
                }
                startService(new Intent(Apart.this, Apart.this.service).putExtra("round", round));
            }

            @Override public void onServiceDisconnected(ComponentName component) {}
        }, BIND_AUTO_CREATE);
    }

    private void gone(ServiceConnection connection, int round) {
        unbindService(connection);
        Code.say("app after the end " + round);
        if (round == 3) leave(4);
    }
}
