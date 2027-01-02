package com.bareapk.typists;

import android.view.inputmethod.InputMethodManager;

/** The same in another process. It wants to see the keyboard, too. */
public class Second extends Typist {
    @Override void typed(String text) {
        if (text.endsWith("shows")) finish();
        else getSystemService(InputMethodManager.class).showSoftInput(field, 0);
    }
}
