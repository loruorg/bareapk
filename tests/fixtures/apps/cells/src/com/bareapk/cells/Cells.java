package com.bareapk.cells;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;
import android.util.Log;
import java.util.HashSet;
import java.util.Set;

/** Binds an isolated service several times. Each name is a process of its own, which ends with its service. */
public class Cells extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final Set<Integer> numbers = new HashSet<>();

    /** One instance of the service. */
    private class Room implements ServiceConnection {
        private final String name;
        private final Runnable next;
        private IBinder binder;

        Room(String name, Runnable next) {
            this.name = name;
            this.next = next;
            Intent intent = new Intent(Cells.this, Cell.class);
            boolean bound = name == null
                    ? bindService(intent, this, Context.BIND_AUTO_CREATE)
                    : bindIsolatedService(intent, Context.BIND_AUTO_CREATE, name, getMainExecutor(), this);
            if (!bound) say(name + " is not there");
        }

        @Override public void onServiceConnected(ComponentName component, IBinder service) {
            say(name + " is " + component.getShortClassName());
            binder = service;
            ask(next);
        }

        @Override public void onServiceDisconnected(ComponentName component) {
            say(name + " is lost");
        }

        void ask(Runnable then) {
            Message question = Message.obtain();
            question.replyTo = new Messenger(new Handler(Looper.getMainLooper(), answer -> {
                numbers.add(answer.arg1);
                then.run();
                return true;
            }));
            try {
                new Messenger(binder).send(question);
            } catch (RemoteException e) {
                throw new IllegalStateException(e);
            }
        }

        void leave(Runnable then) {
            try {
                binder.linkToDeath(() -> handler.post(() -> {
                    say("the process of " + name + " has ended");
                    then.run();
                }), 0);
            } catch (RemoteException e) {
                throw new IllegalStateException(e);
            }
            unbindService(this);
        }
    }

    private Room one;
    private Room two;

    private static void say(String text) {
        Log.i("Cells", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        refuse(Near.class, "one");
        refuse(Cell.class, "one-two");
        numbers.add(android.os.Process.myPid());
        one = new Room("one", () -> two = new Room("two", () -> one.ask(this::change)));
    }

    private void refuse(Class<?> service, String name) {
        try {
            ServiceConnection nobody = new ServiceConnection() {
                @Override public void onServiceConnected(ComponentName component, IBinder binder) {}

                @Override public void onServiceDisconnected(ComponentName component) {}
            };
            bindIsolatedService(new Intent(this, service), BIND_AUTO_CREATE, name, getMainExecutor(), nobody);
            say("no error");
        } catch (IllegalArgumentException e) {
            say(e.getMessage());
        }
    }

    private void change() {
        one.leave(() -> one = new Room("one", () -> two.ask(() -> new Room(null, this::end))));
    }

    private void end() {
        say(numbers.size() + " processes");
    }
}
