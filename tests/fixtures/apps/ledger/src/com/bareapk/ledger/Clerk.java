package com.bareapk.ledger;

import android.app.Service;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.Process;
import android.os.RemoteException;

/** Writes into the same databases from a process of its own. */
public class Clerk extends Service {
    private Book book;

    @Override public IBinder onBind(Intent intent) {
        return new Messenger(new Handler(Looper.getMainLooper(), message -> {
            switch (message.what) {
                case Ledger.OPEN: book = new Book(this, message.arg1 == 1); break;
                case Ledger.WORK: book.work("clerk"); break;
                case Ledger.BREAK: book.begin("clerk"); break;
                case Ledger.END: Process.killProcess(Process.myPid()); break;
            }
            Bundle state = new Bundle();
            // In the middle of a change, this process sees its own part of it.
            if (message.what != Ledger.OPEN) state.putString("state", book.state());
            Message answer = Message.obtain(null, message.what);
            answer.setData(state);
            try {
                message.replyTo.send(answer);
            } catch (RemoteException e) {
                throw new IllegalStateException(e);
            }
            return true;
        })).getBinder();
    }
}
