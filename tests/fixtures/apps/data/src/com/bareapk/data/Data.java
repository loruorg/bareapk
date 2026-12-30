package com.bareapk.data;

import android.app.Activity;
import android.content.ContentValues;
import android.content.Context;
import android.database.CharArrayBuffer;
import android.database.Cursor;
import android.database.CursorWindow;
import android.database.DatabaseUtils;
import android.database.sqlite.SQLiteDatabase;
import android.database.sqlite.SQLiteOpenHelper;
import android.database.sqlite.SQLiteStatement;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.Parcel;
import android.util.Log;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.CountDownLatch;

/** Uses databases as apps do, and logs what it finds. */
public class Data extends Activity {
    private static void log(String text) {
        Log.i("Data", text);
    }

    private interface Step {
        void run() throws Exception;
    }

    /** Runs code that must fail, and logs how. */
    private static void fails(String name, Step step) {
        try {
            step.run();
            log(name + " did not fail");
        } catch (Exception e) {
            log(name + " " + e.getClass().getSimpleName() + ": " + e.getMessage());
        }
    }

    private static class Helper extends SQLiteOpenHelper {
        Helper(Context context, int version) {
            super(context, "items.db", null, version);
        }

        @Override
        public void onConfigure(SQLiteDatabase db) {
            db.setForeignKeyConstraintsEnabled(true);
        }

        @Override
        public void onCreate(SQLiteDatabase db) {
            log("create " + db.getVersion());
            db.execSQL("CREATE TABLE box(id INTEGER PRIMARY KEY, name TEXT)");
            db.execSQL("CREATE TABLE item(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE NOT NULL,"
                    + " weight REAL, picture BLOB, box INTEGER REFERENCES box(id) ON DELETE CASCADE)");
        }

        @Override
        public void onUpgrade(SQLiteDatabase db, int from, int to) {
            log("upgrade " + from + " to " + to);
            db.execSQL("ALTER TABLE item ADD COLUMN color TEXT DEFAULT 'red'");
        }

        @Override
        public void onOpen(SQLiteDatabase db) {
            log("open " + db.getVersion() + " " + db.isReadOnly());
        }
    }

    private static String row(Cursor cursor) {
        List<String> out = new ArrayList<>();
        for (int i = 0; i < cursor.getColumnCount(); i++) {
            String value = cursor.getType(i) == Cursor.FIELD_TYPE_BLOB
                    ? Arrays.toString(cursor.getBlob(i)) : cursor.getString(i);
            out.add(cursor.getType(i) + ":" + value);
        }
        return String.join(" ", out);
    }

    private static void rows(SQLiteDatabase db, String name, String sql, String... args) {
        try (Cursor cursor = db.rawQuery(sql, args)) {
            List<String> out = new ArrayList<>();
            while (cursor.moveToNext()) {
                out.add(row(cursor));
            }
            log(name + " " + out);
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        try {
            basics();
            errors();
            transactions();
            windows();
            language();
            functions();
            search();
            threads();
            cancel();
        } catch (Throwable e) {
            Log.e("Data", "failed", e);
        }
        log("done");
        finish();
    }

    private void basics() {
        try (Helper helper = new Helper(this, 1)) {
            SQLiteDatabase db = helper.getWritableDatabase();
            ContentValues values = new ContentValues();
            values.put("name", "Kiste");
            log("box " + db.insert("box", null, values));
            values.clear();
            values.put("name", "Äpfel");
            values.put("weight", 1.5);
            values.put("picture", new byte[] {1, -1, 0});
            values.put("box", 1);
            log("item " + db.insert("item", null, values));
            values.put("name", "Birnen 🍐");
            values.putNull("weight");
            values.putNull("picture");
            log("item " + db.insertOrThrow("item", null, values));
        }
        try (Helper helper = new Helper(this, 2)) {
            SQLiteDatabase db = helper.getReadableDatabase();
            try (Cursor cursor = db.query("item", new String[] {"id", "name", "weight", "picture", "color"},
                    "box = ?", new String[] {"1"}, null, null, "name DESC", "10")) {
                log("columns " + Arrays.toString(cursor.getColumnNames()) + " " + cursor.getCount());
                while (cursor.moveToNext()) {
                    log("row " + row(cursor));
                }
                log("weight " + cursor.moveToLast() + " " + cursor.getDouble(cursor.getColumnIndexOrThrow("weight"))
                        + " " + cursor.getInt(2) + " " + cursor.getColumnIndex("nothing"));
            }
            ContentValues values = new ContentValues();
            values.put("weight", 2);
            log("update " + db.update("item", values, "name LIKE ?", new String[] {"äpf%"}));
            log("count " + DatabaseUtils.queryNumEntries(db, "item", "weight > 1"));
            log("replace " + db.replace("item", null, valuesOf("name", "Äpfel")));
            log("ignored " + db.insertWithOnConflict("item", null, valuesOf("name", "Äpfel"),
                    SQLiteDatabase.CONFLICT_IGNORE));
            log("delete " + db.delete("box", null, null));
            rows(db, "left", "SELECT id, name, box FROM item");
            log("path " + db.getPath() + " " + db.getPageSize() + " " + db.isWriteAheadLoggingEnabled());
        }
        log("names " + Arrays.asList(databaseList()).contains("items.db"));
        log("deleted " + deleteDatabase("items.db") + " " + getDatabasePath("items.db").exists());
    }

    private static ContentValues valuesOf(String name, String value) {
        ContentValues values = new ContentValues();
        values.put(name, value);
        return values;
    }

    private void errors() {
        SQLiteDatabase db = SQLiteDatabase.create(null);
        db.execSQL("CREATE TABLE t(a UNIQUE, b NOT NULL)");
        db.execSQL("INSERT INTO t VALUES(1, 2)");
        fails("unique", () -> db.execSQL("INSERT INTO t VALUES(?, ?)", new Object[] {1, 3}));
        fails("null", () -> db.insertOrThrow("t", null, valuesOf("a", "x")));
        log("quiet " + db.insert("t", null, valuesOf("a", "x")));
        fails("syntax", () -> db.execSQL("SELEC 1"));
        fails("table", () -> db.rawQuery("SELECT * FROM missing", null));
        fails("query", () -> db.execSQL("SELECT 1"));
        fails("empty", () -> db.compileStatement("SELECT a FROM t WHERE a = 7").simpleQueryForLong());
        fails("binding", () -> db.rawQuery("SELECT ?", new String[] {"a", "b"}));
        fails("mismatch", () -> {
            db.execSQL("CREATE TABLE n(id INTEGER PRIMARY KEY)");
            db.execSQL("INSERT INTO n VALUES('x')");
        });
        fails("missing", () -> SQLiteDatabase.openDatabase(getFilesDir() + "/no.db", null,
                SQLiteDatabase.OPEN_READWRITE));
        fails("closed", () -> {
            db.close();
            db.execSQL("SELECT 1");
        });
    }

    private void transactions() {
        SQLiteDatabase db = openOrCreateDatabase("t.db", MODE_PRIVATE, null);
        db.execSQL("CREATE TABLE t(a INTEGER PRIMARY KEY, b)");
        db.beginTransaction();
        try {
            SQLiteStatement insert = db.compileStatement("INSERT INTO t(b) VALUES(?)");
            for (int i = 0; i < 100; i++) {
                insert.bindLong(1, i * i);
                insert.executeInsert();
            }
            db.beginTransaction();
            db.execSQL("DELETE FROM t WHERE a > 50");
            db.setTransactionSuccessful();
            db.endTransaction();
            log("inside " + DatabaseUtils.longForQuery(db, "SELECT count(*) FROM t", null) + " " + db.inTransaction());
            db.setTransactionSuccessful();
        } finally {
            db.endTransaction();
        }
        db.beginTransactionNonExclusive();
        db.execSQL("DELETE FROM t");
        db.endTransaction();
        log("after " + DatabaseUtils.queryNumEntries(db, "t") + " " + db.inTransaction());
        SQLiteStatement change = db.compileStatement("UPDATE t SET b = b + ? WHERE a <= 10");
        change.bindString(1, "5");
        log("changed " + change.executeUpdateDelete());
        log("text " + DatabaseUtils.stringForQuery(db, "SELECT group_concat(b, '/') FROM t WHERE a < 5", null));
        db.close();
    }

    private void windows() {
        SQLiteDatabase db = openOrCreateDatabase("t.db", MODE_PRIVATE, null);
        db.execSQL("CREATE TABLE big(id INTEGER PRIMARY KEY, text)");
        db.execSQL("WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5000)"
                + " INSERT INTO big SELECT n, hex(zeroblob(500)) || n FROM c");
        try (Cursor cursor = db.rawQuery("SELECT * FROM big ORDER BY id", null)) {
            long ids = 0, lengths = 0;
            log("big " + cursor.getCount());
            while (cursor.moveToNext()) {
                ids += cursor.getLong(0);
                lengths += cursor.getString(1).length();
            }
            log("sum " + ids + " " + lengths);
            cursor.moveToPosition(4999);
            log("last " + cursor.getInt(0) + " " + cursor.moveToFirst() + " " + cursor.getInt(0));
            CharArrayBuffer buffer = new CharArrayBuffer(4);
            cursor.moveToPosition(2);
            cursor.copyStringToBuffer(1, buffer);
            log("buffer " + buffer.sizeCopied + " " + buffer.data[buffer.sizeCopied - 1]);
        }
        fails("large", () -> {
            try (Cursor cursor = db.rawQuery("SELECT zeroblob(3000000)", null)) {
                cursor.moveToFirst();
            }
        });
        db.close();
        CursorWindow window = new CursorWindow("test");
        window.setNumColumns(3);
        window.allocRow();
        window.putString("0x10", 0, 0);
        window.putDouble(1234567.0, 0, 1);
        window.putBlob(new byte[] {5}, 0, 2);
        Parcel parcel = Parcel.obtain();
        window.writeToParcel(parcel, 0);
        parcel.setDataPosition(0);
        CursorWindow copy = CursorWindow.CREATOR.createFromParcel(parcel);
        parcel.recycle();
        log("window " + copy.getNumRows() + " " + copy.getLong(0, 0) + " " + copy.getString(0, 1) + " "
                + copy.getType(0, 2) + " " + copy.getBlob(0, 2).length);
        fails("cell", () -> copy.getString(1, 0));
        copy.close();
        window.close();
    }

    private void language() {
        SQLiteDatabase db = openOrCreateDatabase("t.db", MODE_PRIVATE, null);
        db.execSQL("CREATE TABLE w(w)");
        for (String word : new String[] {"zebra", "Äpfel", "apfel", "Banane", "éclair", "Zoo", "öl"}) {
            db.execSQL("INSERT INTO w VALUES(?)", new Object[] {word});
        }
        rows(db, "binary", "SELECT group_concat(w) FROM (SELECT w FROM w ORDER BY w)");
        rows(db, "localized", "SELECT group_concat(w) FROM (SELECT w FROM w ORDER BY w COLLATE LOCALIZED, w)");
        rows(db, "unicode", "SELECT group_concat(w) FROM (SELECT w FROM w ORDER BY w COLLATE UNICODE)");
        rows(db, "equal", "SELECT count(*) FROM w WHERE w = 'APFEL' COLLATE LOCALIZED");
        rows(db, "like", "SELECT w FROM w WHERE w LIKE 'ÄP%' OR w LIKE '%É%'");
        rows(db, "case", "SELECT upper('äß'), lower('ÄÖ')");
        rows(db, "regexp", "SELECT w FROM w WHERE w REGEXP '[A-Z].*'");
        rows(db, "phones", "SELECT PHONE_NUMBERS_EQUAL('+49 170 1234567', '0170/1234567'),"
                + " PHONE_NUMBERS_EQUAL('110', '112')");
        rows(db, "meta", "SELECT locale FROM android_metadata");
        db.close();
    }

    private void functions() {
        SQLiteDatabase db = SQLiteDatabase.create(null);
        db.setCustomScalarFunction("REVERSE", text -> new StringBuilder(text).reverse().toString());
        db.setCustomAggregateFunction("LONGEST", (a, b) -> a.length() >= b.length() ? a : b);
        db.execSQL("CREATE TABLE t(a)");
        db.execSQL("INSERT INTO t VALUES('one'),('three'),('four')");
        rows(db, "scalar", "SELECT REVERSE(a) FROM t");
        rows(db, "aggregate", "SELECT LONGEST(a) FROM t");
        db.setCustomScalarFunction("BROKEN", text -> {
            throw new IllegalStateException(text);
        });
        fails("broken", () -> rows(db, "broken", "SELECT BROKEN(1)"));
        db.close();
    }

    private void search() {
        SQLiteDatabase db = SQLiteDatabase.create(null);
        db.execSQL("CREATE VIRTUAL TABLE note USING fts4(title, text, tokenize=unicode61)");
        db.execSQL("INSERT INTO note VALUES('Einkauf', 'Brot und Käse'), ('Reise', 'Käse aus Holland')");
        rows(db, "search", "SELECT title, snippet(note, '[', ']') FROM note WHERE note MATCH ?", "kase*");
        db.close();
    }

    private void threads() throws Exception {
        SQLiteDatabase db = openOrCreateDatabase("wal.db", MODE_ENABLE_WRITE_AHEAD_LOGGING, null);
        log("wal " + db.isWriteAheadLoggingEnabled() + " "
                + DatabaseUtils.stringForQuery(db, "PRAGMA journal_mode", null));
        db.execSQL("CREATE TABLE t(a)");
        db.execSQL("INSERT INTO t VALUES(1)");
        db.beginTransactionNonExclusive();
        db.execSQL("INSERT INTO t VALUES(2)");
        CountDownLatch read = new CountDownLatch(1);
        long[] seen = new long[2];
        Thread reader = new Thread(() -> {
            seen[0] = DatabaseUtils.queryNumEntries(db, "t");
            read.countDown();
        });
        reader.start();
        read.await();
        db.setTransactionSuccessful();
        db.endTransaction();
        reader.join();
        log("reader " + seen[0] + " " + DatabaseUtils.queryNumEntries(db, "t"));
        Thread[] writers = new Thread[4];
        for (int i = 0; i < writers.length; i++) {
            writers[i] = new Thread(() -> {
                for (int j = 0; j < 50; j++) {
                    db.execSQL("INSERT INTO t VALUES(" + j + ")");
                }
            });
            writers[i].start();
        }
        for (Thread writer : writers) {
            writer.join();
        }
        log("writers " + DatabaseUtils.queryNumEntries(db, "t"));
        db.close();
    }

    private void cancel() {
        SQLiteDatabase db = SQLiteDatabase.create(null);
        CancellationSignal signal = new CancellationSignal();
        new Thread(() -> {
            try {
                Thread.sleep(100);
            } catch (InterruptedException e) {
                return;
            }
            signal.cancel();
        }).start();
        fails("cancel", () -> {
            try (Cursor cursor = db.rawQuery("WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c)"
                    + " SELECT count(*) FROM c", null, signal)) {
                cursor.getCount();
            }
        });
        db.close();
    }
}
