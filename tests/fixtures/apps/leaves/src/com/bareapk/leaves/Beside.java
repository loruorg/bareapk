package com.bareapk.leaves;

import android.webkit.WebView;

/** The same page in a process of its own. */
public class Beside extends Leaves {
    static {
        WebView.setDataDirectorySuffix("beside");
    }

    @Override protected void begin() {}
}
