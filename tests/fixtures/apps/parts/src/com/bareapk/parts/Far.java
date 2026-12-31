package com.bareapk.parts;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.net.Uri;

/** A provider in a process of its own, which starts when somebody asks for it. */
public final class Far extends ContentProvider {
    private int asked;

    @Override
    public boolean onCreate() {
        Say.it("far onCreate " + getContext().getPackageName());
        return true;
    }

    @Override
    public String getType(Uri uri) {
        return "far/" + uri.getLastPathSegment() + ++asked;
    }

    @Override
    public Cursor query(Uri uri, String[] columns, String selection, String[] args, String order) {
        return null;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        return null;
    }

    @Override
    public int delete(Uri uri, String selection, String[] args) {
        return 0;
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] args) {
        return 0;
    }
}
