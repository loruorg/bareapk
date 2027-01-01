package com.bareapk.secret;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.graphics.Color;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.WindowManager;

/** Has a screen that no picture may show, and one that everybody may see. */
public class Secret extends Activity {
    private View page;

    /** The picture is on the screen when this is in the log. */
    private void show(String text) {
        page.invalidate();
        page.getViewTreeObserver().registerFrameCommitCallback(() -> page.post(() -> Log.i("Secret", text)));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        page = new View(this);
        page.setBackgroundColor(Color.rgb(10, 200, 30));
        setContentView(page);
        show("secret");
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        if (intent.getAction().equals("open")) {
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            show("open");
        } else {
            // A small window that is secret does not hide the large one below it.
            AlertDialog dialog = new AlertDialog.Builder(this).setMessage("code 1234").create();
            dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            dialog.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
            dialog.setOnShowListener(shown -> show("dialog"));
            dialog.show();
        }
    }
}
