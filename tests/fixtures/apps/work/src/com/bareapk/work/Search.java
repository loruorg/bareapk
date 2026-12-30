package com.bareapk.work;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/** The activity that would search. It gives back what it is asked for. */
public class Search extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setResult(RESULT_OK, new Intent().putExtra("found", getIntent().getStringExtra("query")));
        finish();
    }
}
