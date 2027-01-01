package com.bareapk.stores;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import java.io.File;
import java.io.FileNotFoundException;
import java.util.ArrayList;
import java.util.List;

/** Lives in a process of its own, which begins with the first use of the provider. */
public class Store extends Base {
    private final List<String> notes = new ArrayList<>();

    @Override public Cursor query(Uri uri, String[] columns, String where, String[] values, String order) {
        MatrixCursor out = new MatrixCursor(new String[] {"_id", "text"});
        for (int i = 0; i < notes.size(); i++) out.addRow(new Object[] {i, notes.get(i)});
        return out;
    }

    @Override public Uri insert(Uri uri, ContentValues values) {
        notes.add(values.getAsString("text"));
        getContext().getContentResolver().notifyChange(uri, null);
        return Uri.withAppendedPath(uri, String.valueOf(notes.size() - 1));
    }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        File file = new File(getContext().getFilesDir(), "note");
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.parseMode(mode));
    }

    @Override public Bundle call(String method, String argument, Bundle extras) {
        ContentResolver others = getContext().getContentResolver();
        switch (method) {
            case "ask": return others.call(uri("home"), "say", "yes", null);
            case "every": return others.call(uri("every"), "say", null, null);
            default:
                new Handler(Looper.getMainLooper()).post(() -> Process.killProcess(Process.myPid()));
                return null;
        }
    }
}
