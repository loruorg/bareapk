package com.bareapk.signin;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;

/** Opens the page. When it goes on without an answer, the person has come back without one. */
public class Ask extends Activity {
    private boolean isAsked;

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (!isAsked) {
            isAsked = true;
            Signin.page(this);
            return;
        }
        Uri answer = getIntent().getData();
        Signin.log("ask goes on with " + answer);
        setResult(answer == null ? RESULT_CANCELED : RESULT_OK, new Intent().setData(answer));
        finish();
    }

    @Override
    protected void onPause() {
        super.onPause();
        Signin.log("ask onPause");
    }
}
