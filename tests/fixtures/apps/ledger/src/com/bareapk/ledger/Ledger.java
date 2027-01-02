package com.bareapk.ledger;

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

/** Writes into a database together with another process, and goes on when that one dies in the middle of a change. */
public class Ledger extends Activity implements ServiceConnection {
    static final int OPEN = 1;
    static final int WORK = 2;
    static final int BREAK = 3;
    static final int END = 4;

    private final Handler handler = new Handler(Looper.getMainLooper(), this::answered);
    private final Messenger home = new Messenger(handler);
    private Messenger clerk;
    private Book book;
    private boolean hasLog;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        begin(false);
    }

    private void begin(boolean withLog) {
        hasLog = withLog;
        Book.say(withLog ? "with a log" : "without a log");
        deleteDatabase(withLog ? "log.db" : "plain.db");
        book = new Book(this, withLog);
        bindService(new Intent(this, Clerk.class), this, Context.BIND_AUTO_CREATE);
    }

    private void ask(int what) {
        Message message = Message.obtain(null, what, hasLog ? 1 : 0, 0);
        message.replyTo = home;
        try {
            clerk.send(message);
        } catch (RemoteException e) {
            throw new IllegalStateException(e);
        }
    }

    @Override public void onServiceConnected(ComponentName name, IBinder binder) {
        clerk = new Messenger(binder);
        try {
            binder.linkToDeath(() -> handler.post(this::alone), 0);
        } catch (RemoteException e) {
            throw new IllegalStateException(e);
        }
        ask(OPEN);
    }

    private boolean answered(Message answer) {
        switch (answer.what) {
            case OPEN:
                ask(WORK);
                book.work("app");
                break;
            case WORK:
                Book.say("both have worked: " + book.state());
                ask(BREAK);
                break;
            case BREAK:
                Book.say("the clerk sees: " + answer.getData().getString("state"));
                ask(END);
                break;
        }
        return true;
    }

    /** What the other process has not finished is undone, and its lock is gone. */
    private void alone() {
        unbindService(this);
        book.add("app");
        Book.say("without the clerk: " + book.state());
        if (!hasLog) begin(true);
    }

    @Override public void onServiceDisconnected(ComponentName name) {}
}
