package com.bareapk.typists;

import android.app.Activity;
import android.app.Application;
import android.content.Intent;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.Log;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

/** A text field. What the keyboard types there opens the next one, which is in another process. */
public class Typist extends Activity implements TextWatcher {
    private boolean isBack;
    private boolean isDone;
    EditText field;

    static void say(String text) {
        Log.i("Typists", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        field = new EditText(this);
        field.setInputType(InputType.TYPE_CLASS_TEXT);
        field.addTextChangedListener(this);
        setContentView(field);
        field.requestFocus();
    }

    @Override public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (!hasFocus) return;
        say((isBack ? "again in " : "a field in ") + Application.getProcessName());
        if (isBack) field.setText("");
        isBack = true;
    }

    @Override public void beforeTextChanged(CharSequence text, int start, int count, int after) {}

    @Override public void onTextChanged(CharSequence text, int start, int before, int count) {}

    @Override public void afterTextChanged(Editable text) {
        if (text.length() == 0) {
            // The keyboard looks at a field when it starts with it.
            getSystemService(InputMethodManager.class).restartInput(field);
            return;
        }
        say(text.toString());
        typed(text.toString());
    }

    void typed(String text) {
        if (isDone) say("end");
        else startActivity(new Intent(this, Second.class));
        isDone = true;
    }
}
