package com.bareapk.tested;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;

/** An app with something to press and something to write into. The app `tests` has the tests for it. */
public class Tested extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        Button button = new Button(this);
        button.setId(android.R.id.button1);
        button.setText("Press");
        button.setOnClickListener(view -> {
            button.setText("Pressed");
            Log.i("Tested", "pressed");
        });
        EditText field = new EditText(this);
        field.setId(android.R.id.edit);
        page.addView(button);
        page.addView(field);
        setContentView(page);
        Log.i("Tested", "opened with " + getIntent().getStringExtra("by"));
    }
}
