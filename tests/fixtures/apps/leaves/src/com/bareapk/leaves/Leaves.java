package com.bareapk.leaves;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.MotionEvent;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.JsResult;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;

/** A page that never rests: in each moment it has open questions of every kind. Whoever ends the app meets some of them. */
public class Leaves extends Activity {
    private static final String PAGE = "<input type=file style='position:fixed;left:0;top:0;width:100%;height:30%'><canvas id=c width=64 height=64></canvas><video id=v muted></video><script>"
        + "let n = 0, c = document.getElementById('c').getContext('2d'), v = document.getElementById('v');"
        + "v.srcObject = document.getElementById('c').captureStream(); v.play();"
        + "setInterval(() => { n++; c.fillStyle = n % 2 ? 'red' : 'green'; c.fillRect(0, 0, 64, 64); fetch('/slow' + n).catch(() => {}); Own.slow(n);"
        + " if (n % 9 == 0) alert(n); if (n % 7 == 0) { let a = document.createElement('a'); a.href = 'data:application/x-own,' + n; a.download = 'own'; a.click(); } }, 50);"
        + "</script>";
    private final Handler main = new Handler(Looper.getMainLooper());
    private FrameLayout frame;
    private WebView page;
    private final Set<String> met = ConcurrentHashMap.newKeySet();
    private int count;
    private int step;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        frame = new FrameLayout(this);
        setContentView(frame);
        page = make();
        main.postDelayed(this::ask, 70);
        begin();
    }

    protected void begin() {
        say("begins");
        main.postDelayed(() -> startActivity(new Intent(this, Beside.class)), 200);
    }

    @Override protected void onDestroy() {
        main.removeCallbacksAndMessages(null);
        page.destroy();
        super.onDestroy();
    }

    protected void say(String text) {
        Log.i("Leaves", text);
    }

    /** Says when each kind of question has come once. */
    private void meet(String kind) {
        if (met.add(kind) && met.size() == 6) say("has met everything");
    }

    private static void pause(int time) {
        SystemClock.sleep(time);
    }

    private WebView make() {
        WebView page = new WebView(this);
        page.getSettings().setJavaScriptEnabled(true);
        page.addJavascriptInterface(new Object() {
            @JavascriptInterface public int slow(int number) {
                meet("method");
                pause(30);
                return number;
            }
        }, "Own");
        page.setDownloadListener((url, agent, disposition, type, length) -> meet("download"));
        page.setWebViewClient(new WebViewClient() {
            @Override public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
                meet("request");
                pause(120);
                return new WebResourceResponse("text/plain", "utf-8", 200, "OK", Map.of(), new ByteArrayInputStream("words".getBytes(StandardCharsets.UTF_8)));
            }
        });
        page.setWebChromeClient(new WebChromeClient() {
            @Override public boolean onJsAlert(WebView view, String url, String text, JsResult result) {
                meet("alert");
                main.postDelayed(result::confirm, 100);
                return true;
            }

            @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> paths, FileChooserParams params) {
                meet("chooser");
                main.postDelayed(() -> paths.onReceiveValue(null), 150);
                return true;
            }
        });
        frame.addView(page, new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
        page.loadDataWithBaseURL("https://own.test/", PAGE, "text/html", "utf-8", null);
        return page;
    }

    private void tap() {
        long now = SystemClock.uptimeMillis();
        for (int action : new int[] {MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP}) {
            MotionEvent event = MotionEvent.obtain(now, now, action, page.getWidth() / 2f, page.getHeight() / 9f, 0);
            page.dispatchTouchEvent(event);
            event.recycle();
        }
    }

    /** Asks for something new each time, and waits for no answer. */
    private void ask() {
        main.postDelayed(this::ask, 70);
        count++;
        page.evaluateJavascript("new Promise(done => setTimeout(done, 200))", value -> count++);
        page.postVisualStateCallback(count, new WebView.VisualStateCallback() {
            @Override public void onComplete(long number) {
                meet("picture");
            }
        });
        step++;
        if (step % 40 == 0) {
            WebView old = page;
            page = make();
            frame.removeView(old);
            old.destroy();
        } else if (step % 17 == 0) {
            page.reload();
        }
        switch (step % 6) {
            case 0 -> tap();
            case 1 -> CookieManager.getInstance().setCookie("https://own.test/", "n=" + step);
            case 2 -> CookieManager.getInstance().getCookie("https://own.test/");
            case 3 -> page.findAllAsync("word");
            case 4 -> page.draw(new Canvas(Bitmap.createBitmap(64, 64, Bitmap.Config.ARGB_8888)));
            default -> page.saveWebArchive(getCacheDir() + "/page.mht");
        }
    }
}
