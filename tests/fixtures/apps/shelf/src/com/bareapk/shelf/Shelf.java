package com.bareapk.shelf;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.util.Log;
import java.io.InputStream;
import java.io.OutputStream;

/** Lets a person choose a book, a place for a new one, and a whole folder. */
public class Shelf extends Activity {
    private static void log(String text) {
        Log.i("Shelf", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) {
            ask(1, Intent.ACTION_OPEN_DOCUMENT, "text/plain");
        }
    }

    private void ask(int number, String action, String type) {
        Intent intent = new Intent(action);
        if (type != null) {
            intent.addCategory(Intent.CATEGORY_OPENABLE).setType(type).putExtra(Intent.EXTRA_TITLE, "new.txt");
        }
        startActivityForResult(intent, number);
        log("ask " + number);
    }

    @Override
    protected void onActivityResult(int number, int result, Intent data) {
        Uri uri = data.getData();
        log("got " + number + " " + uri);
        try {
            if (number == 1) {
                try (InputStream in = getContentResolver().openInputStream(uri)) {
                    log("bytes " + in.readAllBytes().length);
                }
                ask(2, Intent.ACTION_CREATE_DOCUMENT, "text/plain");
            } else if (number == 2) {
                try (OutputStream out = getContentResolver().openOutputStream(uri)) {
                    out.write("a new book".getBytes());
                }
                try (InputStream in = getContentResolver().openInputStream(uri)) {
                    log("text " + new String(in.readAllBytes()));
                }
                ask(3, Intent.ACTION_OPEN_DOCUMENT_TREE, null);
            } else {
                log("tree " + DocumentsContract.getTreeDocumentId(uri));
                finish();
            }
        } catch (Exception e) {
            log(e.toString());
        }
    }
}
