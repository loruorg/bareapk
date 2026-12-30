package com.bareapk.parts;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** Gives a result and goes. */
public final class Answer extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Say.it("answer onCreate from " + getCallingActivity().getShortClassName());
        setResult(RESULT_OK, new Intent().putExtra("answer", getIntent().getIntExtra("question", 0) * 2));
        finish();
    }
}
