package com.bareapk.typists;

import android.inputmethodservice.InputMethodService;
import android.text.InputType;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;

/** A keyboard in a process of its own. It types by itself when a text field comes, and when it is on the screen. */
public class Keys extends InputMethodService {
    private static int made;

    @Override public void onCreate() {
        super.onCreate();
        made++;
    }

    @Override public View onCreateInputView() {
        View view = new View(this);
        view.setMinimumHeight(200);
        return view;
    }

    @Override public void onStartInput(EditorInfo info, boolean restarting) {
        super.onStartInput(info, restarting);
        if (info.inputType == InputType.TYPE_NULL) return;
        InputConnection field = getCurrentInputConnection();
        CharSequence before = field.getTextBeforeCursor(1, 0);
        if (before != null && before.length() == 0) field.commitText("keyboard " + made + " types", 1);
    }

    @Override public void onWindowShown() {
        super.onWindowShown();
        getCurrentInputConnection().commitText(", and shows", 1);
    }
}
