package com.bareapk.stage;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;

/** A game in a page that takes the whole screen. The app hides its web view meanwhile, as the frameworks for such games do. */
public final class Stage extends Activity {
    private static final String PAGE = "<meta name=viewport content='width=device-width'>"
            + "<style>*{margin:0}body{background:blue}#game{height:100vh;background:lime}</style><div id=game></div><script>"
            + "const game = document.getElementById('game');"
            + "const enter = () => game.requestFullscreen().catch((e) => App.say('refused ' + e.name));"
            + "game.addEventListener('click', () => {"
            + "  if (!document.fullscreenElement) return enter();"
            + "  game.style.background = 'red'; App.say('tap in the game'); });"
            + "addEventListener('keydown', (e) => App.say('key ' + e.key));"
            + "document.addEventListener('visibilitychange', () => App.say('page ' + document.visibilityState));</script>";

    private FrameLayout root;
    private WebView web;

    private final class App {
        @JavascriptInterface
        public void say(String text) {
            Log.i("Stage", text);
        }
    }

    private final class Client extends WebChromeClient {
        private View shown;
        private CustomViewCallback callback;

        @Override
        public void onShowCustomView(View view, CustomViewCallback callback) {
            shown = view;
            this.callback = callback;
            root.addView(view, new FrameLayout.LayoutParams(-1, -1));
            web.setVisibility(View.GONE);
            later("shown");
        }

        @Override
        public void onHideCustomView() {
            root.removeView(shown);
            web.setVisibility(View.VISIBLE);
            callback.onCustomViewHidden();
            later("hidden");
        }
    }

    /** What the page and the screen are when both have settled. */
    private void later(String what) {
        root.postDelayed(() -> web.evaluateJavascript(
                "[document.fullscreenElement?.id, document.visibilityState, document.hasFocus()].join(' ')",
                (state) -> Log.i("Stage", what + " " + state + " " + color())), 700);
    }

    private String color() {
        Bitmap picture = Bitmap.createBitmap(root.getWidth(), root.getHeight(), Bitmap.Config.ARGB_8888);
        root.draw(new Canvas(picture));
        return Integer.toHexString(picture.getPixel(root.getWidth() / 2, root.getHeight() / 2));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        root = new FrameLayout(this);
        web = new WebView(this);
        root.addView(web);
        setContentView(root);
        web.getSettings().setJavaScriptEnabled(true);
        web.addJavascriptInterface(new App(), "App");
        web.setWebChromeClient(new Client());
        web.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageFinished(WebView view, String url) {
                web.requestFocus();
                // Nobody has touched the page yet.
                web.evaluateJavascript("enter()", null);
            }
        });
        web.loadDataWithBaseURL("https://bareapk.test/", PAGE, "text/html", null, null);
    }

    @Override
    public void onBackPressed() {
        // An app that knows nothing of the whole screen. The pages of this one never get it.
        web.setWebChromeClient(new WebChromeClient());
        Log.i("Stage", "back");
    }
}
