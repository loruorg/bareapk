package com.bareapk.web;

import android.app.Activity;
import android.graphics.Bitmap;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.ConsoleMessage;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.JsPromptResult;
import android.webkit.JsResult;
import android.webkit.SslErrorHandler;
import android.webkit.WebBackForwardList;
import android.webkit.WebChromeClient;
import android.webkit.WebMessage;
import android.webkit.WebMessagePort;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** Goes through the features of a web view, one after the other. */
public final class Web extends Activity {
    private WebView web;
    private int step;
    private boolean scrolled;
    private boolean failed;

    private static void say(String text) {
        Log.i("Web", text);
    }

    /** What scripts can call. */
    private final class App {
        @JavascriptInterface
        public String types(boolean b, int i, long l, double d, String s, int[] list) {
            return b + " " + i + " " + l + " " + d + " " + s + " " + Arrays.toString(list)
                    + " " + Thread.currentThread().getName() + " " + (Looper.myLooper() == Looper.getMainLooper());
        }

        /** A library can keep a handler of the thread that runs its methods. */
        @JavascriptInterface
        public void later() {
            new Handler().post(() -> {
                say("later on " + Thread.currentThread().getName());
                runOnUiThread(Web.this::children);
            });
        }

        @JavascriptInterface
        public Child child(String name) {
            return new Child(name);
        }

        @JavascriptInterface
        public String nothing() {
            return null;
        }

        @JavascriptInterface
        public void fail() {
            throw new IllegalStateException("on purpose");
        }

        @JavascriptInterface
        public void pressed(String city) {
            say("pressed with " + city);
            runOnUiThread(() -> web.findAllAsync("the"));
        }

        public String hidden() {
            return "not for scripts";
        }
    }

    private static final class Child {
        private final String name;

        Child(String name) {
            this.name = name;
        }

        @JavascriptInterface
        public String name() {
            return name;
        }
    }

    private final class Client extends WebViewClient {
        @Override
        public void onPageStarted(WebView view, String url, Bitmap icon) {
            say("started " + url);
        }

        @Override
        public void onPageFinished(WebView view, String url) {
            // The page that says what is wrong has a title of its own.
            String title = failed ? "of an error" : view.getTitle();
            failed = false;
            say("finished " + url + " title " + title + " progress " + view.getProgress());
            next();
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            say("override " + request.getUrl() + " main " + request.isForMainFrame() + " " + request.getMethod());
            return request.getUrl().getScheme().equals("bareapk");
        }

        @Override
        public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
            Uri url = request.getUrl();
            if (!"bareapk.test".equals(url.getHost())) {
                return null;
            }
            boolean onMain = Looper.myLooper() == Looper.getMainLooper();
            String path = url.getPath();
            if (path.equals("/second.html")) {
                say("intercept " + path + " main frame " + request.isForMainFrame() + " main thread " + onMain);
                return answer("text/html", "<title>Second</title><p>Second page</p>");
            }
            if (path.equals("/picture.svg")) {
                return answer("image/svg+xml",
                        "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><rect width='40' height='40'/></svg>");
            }
            return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found", null,
                    new ByteArrayInputStream(new byte[0]));
        }

        @Override
        public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
            failed = true;
            say("error " + error.getErrorCode() + " " + error.getDescription() + " " + request.getUrl());
        }

        @Override
        public void onReceivedHttpError(WebView view, WebResourceRequest request, WebResourceResponse response) {
            say("http error " + response.getStatusCode() + " " + request.getUrl());
        }

        @Override
        public void onReceivedSslError(WebView view, SslErrorHandler handler, SslError error) {
            say("ssl error " + error.getPrimaryError());
            handler.cancel();
        }
    }

    private final class Chrome extends WebChromeClient {
        @Override
        public boolean onConsoleMessage(ConsoleMessage message) {
            say("console " + message.messageLevel() + " " + message.message());
            return true;
        }

        @Override
        public boolean onJsConfirm(WebView view, String url, String message, JsResult result) {
            say("confirm " + message);
            result.confirm();
            return true;
        }

        @Override
        public boolean onJsPrompt(WebView view, String url, String message, String first, JsPromptResult result) {
            say("prompt " + message + " " + first);
            result.confirm(first + "!");
            return true;
        }
    }

    private static WebResourceResponse answer(String type, String body) {
        return new WebResourceResponse(type, "utf-8",
                new ByteArrayInputStream(body.getBytes(StandardCharsets.UTF_8)));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        web = new WebView(this);
        WebSettings settings = web.getSettings();
        say("scripts " + settings.getJavaScriptEnabled() + " zoom " + settings.getTextZoom()
                + " files " + settings.getAllowFileAccess() + " fonts " + settings.getSansSerifFontFamily());
        say("agent " + settings.getUserAgentString().replaceAll("[0-9.]+", "N").replaceAll("Build/[^;]*", "Build/X"));
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        say("url " + web.getUrl() + " back " + web.canGoBack() + " progress " + web.getProgress());
        web.setWebViewClient(new Client());
        web.setWebChromeClient(new Chrome());
        web.setOnScrollChangeListener((view, x, y, oldX, oldY) -> {
            if (!scrolled && y > 100) {
                scrolled = true;
                say("scrolled down");
            }
            if (scrolled && y == 0 && oldY > 0) {
                say("scrolled up");
            }
        });
        web.setFindListener((active, count, done) -> say("found " + active + " of " + count));
        web.addJavascriptInterface(new App(), "App");
        setContentView(web);
        next();
    }

    private void evaluate(String script, Runnable then) {
        web.evaluateJavascript(script, result -> {
            say("result " + result);
            then.run();
        });
    }

    private void next() {
        step++;
        switch (step) {
            case 1:
                web.loadDataWithBaseURL("https://bareapk.test/base/", "<html><head><title>Data</title></head><body>"
                        + "<script>console.log('here ' + location.href); "
                        + "localStorage.setItem('kept', 'yes');</script>Hello</body></html>", "text/html", "utf-8", null);
                break;
            case 2:
                say("url " + web.getUrl());
                evaluate("[1, 2.5, 'a<b', null, {b: true, a: undefined}]", this::objects);
                break;
            case 3:
                say("url " + web.getUrl() + " back " + web.canGoBack());
                evaluate("getComputedStyle(document.querySelector('h1')).color + ' ' + document.images[0].naturalWidth",
                        () -> say("ready"));
                break;
            case 4:
                WebBackForwardList list = web.copyBackForwardList();
                say("history " + list.getSize() + " at " + list.getCurrentIndex() + " "
                        + list.getItemAtIndex(1).getUrl() + " " + list.getCurrentItem().getTitle());
                web.goBack();
                break;
            case 5:
                say("url " + web.getUrl() + " forward " + web.canGoForward());
                web.loadUrl("https://bareapk.test/missing");
                break;
            case 6:
                web.loadUrl("https://127.0.0.1:64999/refused");
                break;
            case 7:
                web.loadUrl("http://plain.test/x");
                break;
            case 8:
                web.loadData("<title>Percent</title><p id=x>100% sure %26 %23", "text/html", "utf-8");
                break;
            case 9:
                evaluate("document.getElementById('x').textContent + origin", this::cookies);
                break;
            case 10:
                messages();
                break;
            default:
                break;
        }
    }

    private void objects() {
        evaluate("App.types(true, 3.9, 5, 0.5, 'text', [1, 2])", () ->
                evaluate("App.types('no', null, 'x', undefined, 7, null)", () ->
                web.evaluateJavascript("App.later()", null)));
    }

    private void children() {
        evaluate("App.child('nine').name() + typeof App.nothing() + typeof App.hidden", () ->
                evaluate("(() => { try { App.fail() } catch (e) { return String(e) } })()", () ->
                evaluate("confirm('Sure?') + prompt('Name?', 'Zoe') + localStorage.getItem('kept')", () ->
                web.loadUrl("file:///android_asset/first.html"))));
    }

    private void cookies() {
        CookieManager cookies = CookieManager.getInstance();
        cookies.setCookie("https://bareapk.test/", "one=1; Max-Age=1000", set -> {
            say("cookie set " + set + " " + cookies.getCookie("https://bareapk.test/x"));
            cookies.removeAllCookies(gone -> {
                say("cookies gone " + gone + " " + cookies.getCookie("https://bareapk.test/x"));
                web.loadDataWithBaseURL("https://bareapk.test/", "<script>onmessage = e => {"
                        + "e.ports[0].onmessage = m => e.ports[0].postMessage(e.data + ' ' + m.data);"
                        + "}</script>", "text/html", null, null);
            });
        });
    }

    private void messages() {
        WebMessagePort[] ports = web.createWebMessageChannel();
        ports[0].setWebMessageCallback(new WebMessagePort.WebMessageCallback() {
            @Override
            public void onMessage(WebMessagePort port, WebMessage message) {
                say("message " + message.getData());
                port.close();
                insideScroll();
            }
        });
        web.postWebMessage(new WebMessage("to window", new WebMessagePort[] {ports[1]}), Uri.parse("https://bareapk.test"));
        ports[0].postMessage(new WebMessage("to port"));
    }

    /** A page that is as high as its content, in a view that scrolls. */
    private void insideScroll() {
        ScrollView scroll = new ScrollView(this);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        WebView tall = new WebView(this);
        tall.setWebViewClient(new WebViewClient());
        column.addView(tall, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        scroll.addView(column);
        setContentView(scroll);
        web.destroy();
        tall.loadDataWithBaseURL(null,
                "<body style='margin:0'><div style='height:2000px;background:linear-gradient(red,blue)'></div>",
                "text/html", "utf-8", null);
        float density = getResources().getDisplayMetrics().density;
        tall.addOnLayoutChangeListener((View view, int l, int t, int r, int b, int ol, int ot, int or, int ob) -> {
            if (Math.abs((b - t) / density - 2000) < 3) {
                say("tall page has its height");
            }
        });
    }
}
