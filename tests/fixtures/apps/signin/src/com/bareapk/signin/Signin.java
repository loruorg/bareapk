package com.bareapk.signin;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;

/** Signs in on a page in the browser, in the two ways that libraries have for it. */
public class Signin extends Activity {
    private static final int ANSWERED = 1;
    private static final int GIVEN_UP = 2;

    static void log(String text) {
        Log.i("Signin", text);
    }

    static void page(Activity from) {
        log("page");
        from.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("https://bareapk.com/")));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        log("start");
        startActivityForResult(new Intent(this, Ask.class), ANSWERED);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        log("result " + request + " " + result + " " + data.getData());
        if (request == ANSWERED) {
            startActivityForResult(new Intent(this, Ask.class), GIVEN_UP);
        } else {
            // This activity gets the answer itself.
            page(this);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        log("gets " + intent.getData());
        setIntent(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        log("onResume " + getIntent().getData());
    }

    @Override
    protected void onPause() {
        super.onPause();
        log("onPause");
    }
}
