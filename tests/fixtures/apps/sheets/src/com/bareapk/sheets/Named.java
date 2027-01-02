package com.bareapk.sheets;

import android.os.Bundle;
import android.webkit.WebView;

/** Has a folder of its own, as a phone asks for it. */
public class Named extends Sheet {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        WebView.setDataDirectorySuffix(getPackageName() + ":named");
        say("same agent " + hasSameAgent());
        show("named", () -> {});
    }
}
