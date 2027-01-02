package com.bareapk.ledger;

import android.app.Application;
import android.content.Context;
import android.database.DatabaseUtils;
import android.database.sqlite.SQLiteDatabase;
import android.util.Log;

/** A database that two processes use at the same time. */
class Book {
    static final int TIMES = 150;

    private final SQLiteDatabase data;

    /** With a log, readers and a writer work at once. Without one, they wait for each other. */
    Book(Context context, boolean hasLog) {
        int flags = Context.MODE_PRIVATE | (hasLog ? Context.MODE_ENABLE_WRITE_AHEAD_LOGGING : 0);
        data = context.openOrCreateDatabase(hasLog ? "log.db" : "plain.db", flags, null);
        data.execSQL("CREATE TABLE IF NOT EXISTS sums(n INTEGER)");
        data.execSQL("CREATE TABLE IF NOT EXISTS lines(who TEXT, n INTEGER)");
        data.execSQL("INSERT INTO sums SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM sums)");
    }

    static void say(String text) {
        Log.i("Ledger", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    /** Adds one again and again. Each step reads what the other process has written last. */
    void work(String who) {
        for (int i = 0; i < TIMES; i++) {
            data.beginTransaction();
            try {
                long now = DatabaseUtils.longForQuery(data, "SELECT n FROM sums", null);
                data.execSQL("UPDATE sums SET n = ?", new Object[] {now + 1});
                data.execSQL("INSERT INTO lines VALUES (?, ?)", new Object[] {who, i});
                data.setTransactionSuccessful();
            } finally {
                data.endTransaction();
            }
        }
    }

    /** Begins a change that never comes to its end. */
    void begin(String who) {
        data.beginTransaction();
        data.execSQL("UPDATE sums SET n = -1");
        data.execSQL("INSERT INTO lines VALUES (?, -1)", new Object[] {who});
    }

    void add(String who) {
        data.execSQL("INSERT INTO lines VALUES (?, 1000)", new Object[] {who});
    }

    /** The sum, the lines, and whether the file is whole. */
    String state() {
        return "sum " + DatabaseUtils.longForQuery(data, "SELECT n FROM sums", null) + ", lines "
                + DatabaseUtils.queryNumEntries(data, "lines") + ", " + DatabaseUtils.stringForQuery(data, "PRAGMA integrity_check", null);
    }
}
