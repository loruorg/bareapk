package com.bareapk.sheets;

import android.app.Activity;
import android.app.Application;
import android.content.Intent;
import android.util.Log;
import android.webkit.CookieManager;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/** Shows a page in the process of its activity. */
abstract class Sheet extends Activity {
    private static final String ADDRESS = "https://bareapk.test/";

    static void say(String text) {
        Log.i("Sheets", text);
    }

    static String process() {
        return Application.getProcessName().replace("com.bareapk.", "");
    }

    /** Loads a page with one word, and says it when the page is there. */
    void show(String word, Runnable next) {
        WebView view = new WebView(this);
        view.setWebViewClient(new WebViewClient() {
            @Override public void onPageFinished(WebView of, String url) {
                CookieManager cookies = CookieManager.getInstance();
                String before = cookies.getCookie(ADDRESS);
                cookies.setCookie(ADDRESS, "word=" + word);
                say(process() + " shows " + of.getTitle() + ", cookie " + before + ", then " + cookies.getCookie(ADDRESS));
                next.run();
            }
        });
        setContentView(view);
        view.loadDataWithBaseURL(ADDRESS, "<title>" + word + "</title><p>The word is " + word, "text/html", "utf-8", null);
    }

    /** Opens the next one, which has to name itself to servers in the same way. */
    void open(Class<?> next) {
        startActivity(new Intent(this, next).putExtra("agent", WebSettings.getDefaultUserAgent(this)));
    }

    boolean hasSameAgent() {
        return WebSettings.getDefaultUserAgent(this).equals(getIntent().getStringExtra("agent"));
    }
}
