package com.bareapk.hello;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;

public class SecondActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Log.i("Hello", "SecondActivity.onCreate");
        setResult(RESULT_OK, new Intent().putExtra("word", "done"));
        finish();
    }
}
