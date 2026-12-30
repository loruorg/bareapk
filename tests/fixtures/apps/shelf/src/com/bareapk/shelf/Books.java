package com.bareapk.shelf;

import android.database.Cursor;
import android.database.MatrixCursor;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.ProxyFileDescriptorCallback;
import android.os.storage.StorageManager;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.provider.DocumentsContract.Root;
import android.provider.DocumentsProvider;
import android.system.ErrnoException;
import android.system.OsConstants;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.Arrays;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/** Offers a shelf with books. Its first answer is empty and says that more is coming, as that of a server. */
public class Books extends DocumentsProvider {
    private static final String[] FIELDS = {
        Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE, Document.COLUMN_FLAGS,
        Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED
    };
    private final Map<String, byte[]> texts = new ConcurrentHashMap<>();
    private Handler handler;
    private boolean asked;

    /** On a phone the file picker is another process, so its questions never come on the main thread. */
    private static void check() {
        if (Looper.getMainLooper().isCurrentThread()) {
            throw new IllegalStateException("asked on the main thread");
        }
    }

    @Override
    public boolean onCreate() {
        texts.put("shelf/poem.txt", "Roses are red".getBytes());
        HandlerThread thread = new HandlerThread("books");
        thread.start();
        handler = new Handler(thread.getLooper());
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

    @Override
    public String createDocument(String parent, String type, String name) {
        check();
        String id = parent + "/" + name;
        texts.put(id, new byte[0]);
        return id;
    }

    /** A file whose contents come from here with each read and write, as those of a server do. */
    @Override
    public ParcelFileDescriptor openDocument(String id, String mode, CancellationSignal signal)
            throws FileNotFoundException {
        ProxyFileDescriptorCallback callback = new ProxyFileDescriptorCallback() {
            @Override
            public long onGetSize() {
                return texts.get(id).length;
            }

            @Override
            public int onRead(long offset, int size, byte[] data) throws ErrnoException {
                byte[] text = texts.get(id);
                if (offset > text.length) {
                    throw new ErrnoException("read", OsConstants.EINVAL);
                }
                int length = Math.min(size, text.length - (int) offset);
                System.arraycopy(text, (int) offset, data, 0, length);
                return length;
            }

            @Override
            public int onWrite(long offset, int size, byte[] data) {
                byte[] text = Arrays.copyOf(texts.get(id), (int) offset + size);
                System.arraycopy(data, 0, text, (int) offset, size);
                texts.put(id, text);
                return size;
            }

            @Override
            public void onRelease() {
            }
        };
        try {
            int bits = ParcelFileDescriptor.parseMode(mode);
            return getContext().getSystemService(StorageManager.class).openProxyFileDescriptor(bits, callback, handler);
        } catch (IOException e) {
            throw new FileNotFoundException(e.getMessage());
        }
    }
}
