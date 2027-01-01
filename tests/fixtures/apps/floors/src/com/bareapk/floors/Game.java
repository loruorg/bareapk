package com.bareapk.floors;

import static com.bareapk.floors.House.say;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Parcel;
import android.os.RemoteException;
import android.system.ErrnoException;
import android.system.Os;
import android.widget.TextView;

/** Goes on in a process of its own when the first one has ended, and needs that one again. */
public class Game extends Activity implements ServiceConnection {
    private int porters;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        String way = getIntent().getStringExtra("way");
        say("game " + ++House.opened + " in " + House.shortName() + " to " + way);
        TextView view = new TextView(this);
        view.setText("the game");
        setContentView(view);
        if (way.equals("crash")) {
            bindService(new Intent(this, Porter.class), this, Context.BIND_AUTO_CREATE);
        } else {
            look(getIntent().getIntExtra("pid", 0));
        }
    }

    @Override public void onServiceConnected(ComponentName name, IBinder service) {
        say("porter " + ++porters + " is there");
        if (porters == 2) {
            startActivityForResult(new Intent(this, Cellar.class), 1);
            return;
        }
        Parcel data = Parcel.obtain();
        try {
            service.transact(Porter.CRASH, data, null, IBinder.FLAG_ONEWAY);
        } catch (RemoteException e) {
            throw new IllegalStateException(e);
        } finally {
            data.recycle();
        }
    }

    @Override public void onServiceDisconnected(ComponentName name) {
        say("porter " + porters + " is gone");
    }

    @Override protected void onActivityResult(int request, int code, Intent data) {
        say("game goes on, games " + House.opened + ", porters " + porters);
        unbindService(this);
        end("7");
    }

    /** Waits until the process of the hall is gone. */
    private void look(int pid) {
        try {
            Os.kill(pid, 0);
            new Handler(Looper.getMainLooper()).postDelayed(() -> look(pid), 20);
        } catch (ErrnoException e) {
            say("the hall is gone");
            end("8");
        }
    }

    private void end(String points) {
        setResult(5, new Intent().putExtra("points", points));
        finish();
    }
}
