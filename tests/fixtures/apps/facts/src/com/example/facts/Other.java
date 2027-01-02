package com.example.facts;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.ParcelFileDescriptor.AutoCloseOutputStream;
import android.util.Log;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/** Asks for the same facts in a process of its own, and writes the answers into the pipe that the caller gives. */
public class Other extends Service {
    static final int ASK = IBinder.FIRST_CALL_TRANSACTION;

    /** The same in a process that may do nearly nothing, as the pages of a browser have it. */
    public static final class Isolated extends Other {}

    @Override
    public IBinder onBind(Intent intent) {
        return new Binder() {
            @Override
            protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
                if (code != ASK) {
                    return false;
                }
                ParcelFileDescriptor to = ParcelFileDescriptor.CREATOR.createFromParcel(data);
                new Thread(() -> answer(to), "facts").start();
                return true;
            }
        };
    }

    private void answer(ParcelFileDescriptor to) {
        Table table = new Table();
        Ways.forget();
        Facts.askShared(table, this);
        try (OutputStream out = new AutoCloseOutputStream(to)) {
            out.write(table.lines().getBytes(StandardCharsets.UTF_8));
        } catch (IOException | org.json.JSONException e) {
            Log.i(Facts.TAG, "a process beside failed: " + e);
        }
    }
}
