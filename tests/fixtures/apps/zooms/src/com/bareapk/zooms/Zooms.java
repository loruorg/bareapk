package com.bareapk.zooms;

import android.app.Activity;
import android.os.Bundle;
import android.webkit.WebView;

/** Shows a page and takes a new density itself, so the page is not made again. */
public class Zooms extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        WebView web = new WebView(this);
        setContentView(web);
        web.loadData("<meta name=viewport content='width=device-width'><p>wide", "text/html", null);
    }
}
