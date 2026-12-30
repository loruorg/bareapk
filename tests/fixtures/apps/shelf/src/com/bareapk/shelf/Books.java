package com.bareapk.shelf;

import android.database.Cursor;
import android.database.MatrixCursor;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.provider.DocumentsContract.Root;
import android.provider.DocumentsProvider;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/** Offers a shelf with books. Its first answer is empty and says that more is coming, as that of a server. */
public class Books extends DocumentsProvider {
    private static final String[] FIELDS = {
        Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_FLAGS,
        Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED
    };
    private boolean asked;

    /** On a phone the file picker is another process, so its questions never come on the main thread. */
    private static void check() {
        if (Looper.getMainLooper().isCurrentThread()) {
            throw new IllegalStateException("asked on the main thread");
        }
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public Cursor queryRoots(String[] projection) {
        check();
        String[] fields = {Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_FLAGS, Root.COLUMN_ICON};
        MatrixCursor cursor = new MatrixCursor(fields);
        cursor.addRow(new Object[] {"shelf", "shelf", "Shelf", Root.FLAG_SUPPORTS_CREATE | Root.FLAG_SUPPORTS_IS_CHILD, 0});
        return cursor;
    }

    private static void add(MatrixCursor cursor, String id) {
        boolean isFolder = id.equals("shelf") || id.endsWith("/box");
        String name = id.substring(id.lastIndexOf('/') + 1);
        String type = isFolder ? Document.MIME_TYPE_DIR : name.endsWith(".txt") ? "text/plain" : "image/png";
        cursor.addRow(new Object[] {id, name, type, isFolder ? Document.FLAG_DIR_SUPPORTS_CREATE : 0, 0, 0});
    }

    @Override
    public Cursor queryDocument(String id, String[] projection) {
        MatrixCursor cursor = new MatrixCursor(projection != null ? projection : FIELDS);
        MatrixCursor.RowBuilder row = cursor.newRow();
        row.add(Document.COLUMN_DOCUMENT_ID, id);
        row.add(Document.COLUMN_DISPLAY_NAME, id.substring(id.lastIndexOf('/') + 1));
        return cursor;
    }

    @Override
    public Cursor queryChildDocuments(String id, String[] projection, String order) {
        check();
        MatrixCursor cursor = new MatrixCursor(FIELDS);
        if (!asked) {
            asked = true;
            Bundle extras = new Bundle();
            extras.putBoolean(DocumentsContract.EXTRA_LOADING, true);
            cursor.setExtras(extras);
        } else if (id.equals("shelf")) {
            add(cursor, "shelf/poem.txt");
            add(cursor, "shelf/cover.png");
            add(cursor, "shelf/box");
        }
        return cursor;
    }

    @Override
    public boolean isChildDocument(String parent, String id) {
        return id.startsWith(parent + "/");
    }

    private File file(String id) {
        return new File(getContext().getFilesDir(), id.replace('/', '_'));
    }

    @Override
    public String createDocument(String parent, String type, String name) throws FileNotFoundException {
        check();
        String id = parent + "/" + name;
        try {
            file(id).createNewFile();
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
        return id;
    }

    @Override
    public ParcelFileDescriptor openDocument(String id, String mode, CancellationSignal signal)
            throws FileNotFoundException {
        int bits = ParcelFileDescriptor.parseMode(mode) | ParcelFileDescriptor.MODE_CREATE;
        return ParcelFileDescriptor.open(file(id), bits);
    }
}
