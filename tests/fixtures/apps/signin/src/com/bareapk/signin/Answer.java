package com.bareapk.signin;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Gets the address to which the page leads, and gives it to the activity that waits. */
public class Answer extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Signin.log("answer " + getIntent().getData());
        int flags = Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP;
        startActivity(new Intent(this, Ask.class).setData(getIntent().getData()).addFlags(flags));
        finish();
    }
}
