package com.example.facts;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.ParcelFileDescriptor.AutoCloseInputStream;
import android.util.Log;
import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;

/** The same questions in other processes of the app. An answer that differs is one more answer for the fact. */
final class Beside {
    private static final int PATIENCE_S = 30;
    /** Facts that belong to one process, or that change from one moment to the next. */
    private static final String SKIPPED = "process\\..*|memory\\.(available_bytes|storage_free_bytes)|sensors\\.values\\..*";

    private Beside() {}

    static void ask(Table table, Context context) throws Exception {
        ask(table, context, "a second process", Other.class);
        ask(table, context, "an isolated process", Other.Isolated.class);
    }

    private static void ask(Table table, Context context, String process, Class<?> service) throws Exception {
        BlockingQueue<IBinder> found = new ArrayBlockingQueue<>(1);
        ServiceConnection connection = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder binder) {
                found.offer(binder);
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {}
        };
        context.bindService(new Intent(context, service), connection, Context.BIND_AUTO_CREATE);
        try {
            IBinder binder = found.poll(PATIENCE_S, TimeUnit.SECONDS);
            if (binder == null) {
                throw new IOException(process + " did not start");
            }
            int same = 0;
            int others = 0;
            for (String line : answers(binder).split("\n")) {
                JSONObject one = new JSONObject(line);
                String fact = one.optString("fact");
                // A line without a fact is a text for the search.
                if (fact.isEmpty() || fact.matches(SKIPPED)) {
                    continue;
                }
                if (table.beside(process, fact, one.getString("way"), one.getString("answer"))) {
                    same++;
                } else {
                    others++;
                }
            }
            Log.i(Facts.TAG, process + ": " + same + " times the same answer, " + others + " times another one");
        } finally {
            context.unbindService(connection);
        }
    }

    private static String answers(IBinder binder) throws Exception {
        ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
        Parcel data = Parcel.obtain();
        pipe[1].writeToParcel(data, 0);
        binder.transact(Other.ASK, data, null, IBinder.FLAG_ONEWAY);
        data.recycle();
        pipe[1].close();
        try (InputStream in = new AutoCloseInputStream(pipe[0])) {
            return Ways.read(in);
        }
    }
}
