package com.bareapk.hello;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.widget.TextView;

public class MainActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Log.i("Hello", "MainActivity.onCreate");
        setContentView(R.layout.main);
        TextView title = findViewById(R.id.title);
        title.setText(getString(R.string.greeting, "Android"));
        findViewById(R.id.open).setOnClickListener(
                view -> startActivityForResult(new Intent(this, SecondActivity.class), 7));
        View box = findViewById(R.id.box);
        box.addOnLayoutChangeListener((view, left, top, right, bottom, l, t, r, b) -> {
            if (left != l || top != t || right != r || bottom != b) {
                Log.i("Hello", "box " + left + "," + top + " " + right + "," + bottom + " title "
                        + title.getWidth() + "x" + title.getHeight());
            }
        });
    }

    @Override
    protected void onStart() {
        super.onStart();
        Log.i("Hello", "MainActivity.onStart");
    }

    @Override
    protected void onResume() {
        super.onResume();
        Log.i("Hello", "MainActivity.onResume");
    }

    @Override
    protected void onPause() {
        super.onPause();
        Log.i("Hello", "MainActivity.onPause");
    }

    @Override
    protected void onStop() {
        super.onStop();
        Log.i("Hello", "MainActivity.onStop");
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        Log.i("Hello", "MainActivity.onActivityResult " + request + " " + result + " " + data.getStringExtra("word"));
    }
}
