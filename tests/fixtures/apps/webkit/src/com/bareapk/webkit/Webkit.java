package com.bareapk.webkit;

import android.app.Activity;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Message;
import android.util.Log;
import android.view.KeyEvent;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.GeolocationPermissions;
import android.webkit.JavascriptInterface;
import android.webkit.JsResult;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebBackForwardList;
import android.webkit.WebChromeClient;
import android.webkit.WebMessage;
import android.webkit.WebMessagePort;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.LinearLayout;
import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/** What the tests of Android expect of a web view, without a server: this app answers all requests itself. */
public final class Webkit extends Activity {
    private static final String HOST = "https://bareapk.test/";

    private LinearLayout column;
    private WebView web;
    private WebView other;
    private Runnable finished;
    private final List<Runnable> steps = new ArrayList<>();

    private static void say(String text) {
        Log.i("Webkit", text);
    }

    private static String thrown(Runnable work) {
        try {
            work.run();
            return "nothing";
        } catch (RuntimeException e) {
            return e.getClass().getSimpleName();
        }
    }

    private class Client extends WebViewClient {
        @Override
        public void onPageFinished(WebView view, String url) {
            Runnable then = finished;
            finished = null;
            if (then != null) {
                then.run();
            }
        }

        @Override
        public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
            Uri url = request.getUrl();
            if (!"bareapk.test".equals(url.getHost())) {
                return null;
            }
            String path = url.getPath().substring(1);
            String own = request.getRequestHeaders().get("X-Own");
            String more = own == null ? "" : " own " + own;
            String body = "<title>" + path + "</title><p id=p>" + request.getMethod() + more + "</p>";
            if (path.equals("links")) {
                body += "<style>*{margin:0}a,img,p{display:block;height:100px}</style>"
                        + "<a href='tel:123'>phone</a><a href='mailto:a@b.c'>mail</a>"
                        + "<a href='geo:0,0?q=Berlin'>map</a><a href='/one'>one</a><img src='/picture.svg'>";
            }
            if (path.endsWith(".svg")) {
                return answer("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>");
            }
            return answer("text/html", "<!DOCTYPE html>" + body);
        }
    }

    private static WebResourceResponse answer(String type, String body) {
        return new WebResourceResponse(type, "utf-8",
                new ByteArrayInputStream(body.getBytes(StandardCharsets.UTF_8)));
    }

    private void open(String path, Runnable then) {
        finished = then;
        web.loadUrl(HOST + path);
    }

    private void data(String body, Runnable then) {
        finished = then;
        web.loadDataWithBaseURL(HOST, body, "text/html", "utf-8", null);
    }

    private void evaluate(String script, ValueCallback<String> then) {
        web.evaluateJavascript(script, then);
    }

    /** Evaluates a script and logs its result. */
    private void show(String name, String script) {
        evaluate(script, result -> {
            say(name + " " + result);
            next();
        });
    }

    private void next() {
        if (steps.isEmpty()) {
            say("end");
        } else {
            steps.remove(0).run();
        }
    }

    private WebView make() {
        WebView view = new WebView(this);
        view.getSettings().setJavaScriptEnabled(true);
        view.setWebViewClient(new Client());
        return view;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        web = make();
        column.addView(web, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        setContentView(column);
        steps.add(this::settings);
        steps.add(this::threads);
        steps.add(this::history);
        steps.add(this::state);
        steps.add(this::requests);
        steps.add(this::resend);
        steps.add(this::keys);
        steps.add(this::hits);
        steps.add(this::objects);
        steps.add(this::ports);
        steps.add(this::windows);
        steps.add(this::dialogs);
        steps.add(this::files);
        steps.add(this::position);
        steps.add(this::permissions);
        steps.add(this::cookies);
        steps.add(this::storage);
        steps.add(this::network);
        steps.add(this::provider);
        steps.add(this::zoom);
        steps.add(this::server);
        steps.add(this::library);
        steps.add(this::printing);
        steps.add(this::ending);
        next();
    }

    private void settings() {
        WebSettings s = web.getSettings();
        say("numbers " + s.getCacheMode() + " " + s.getDefaultFontSize() + " " + s.getDefaultFixedFontSize() + " "
                + s.getMinimumFontSize() + " " + s.getMinimumLogicalFontSize() + " " + s.getMixedContentMode());
        say("words " + s.getDefaultTextEncodingName() + " " + s.getStandardFontFamily() + " " + s.getFixedFontFamily()
                + " " + s.getSerifFontFamily() + " " + s.getCursiveFontFamily() + " " + s.getFantasyFontFamily()
                + " " + s.getLayoutAlgorithm() + " " + s.getPluginState());
        say("switches " + s.getBuiltInZoomControls() + s.getDisplayZoomControls() + s.supportZoom()
                + s.getJavaScriptCanOpenWindowsAutomatically() + s.getLoadsImagesAutomatically()
                + s.getUseWideViewPort() + s.getLoadWithOverviewMode() + s.supportMultipleWindows()
                + s.getDomStorageEnabled() + s.getDatabaseEnabled() + s.getAllowContentAccess()
                + s.getMediaPlaybackRequiresUserGesture() + s.getBlockNetworkImage() + s.getSafeBrowsingEnabled());
        s.setDefaultFontSize(1000);
        s.setMinimumFontSize(-10);
        say("limits " + s.getDefaultFontSize() + " " + s.getMinimumFontSize());
        s.setDefaultFontSize(16);
        s.setMinimumFontSize(8);
        s.setTextSize(WebSettings.TextSize.LARGER);
        say("zoom " + s.getTextZoom() + " " + s.getTextSize());
        s.setTextZoom(100);
        String agent = s.getUserAgentString();
        s.setUserAgentString("Own/1");
        open("agent", () -> evaluate("navigator.userAgent", own -> {
            s.setUserAgentString(null);
            say("agent " + own + " " + s.getUserAgentString().equals(agent) + " "
                    + WebSettings.getDefaultUserAgent(this).equals(agent));
            next();
        }));
    }

    private void threads() {
        WebView view = web;
        Thread thread = new Thread(() -> {
            String name = thrown(view::getUrl);
            runOnUiThread(() -> {
                say("other thread " + name);
                next();
            });
        });
        thread.start();
    }

    private void history() {
        web.clearHistory();
        open("one", () -> open("two", () -> open("three#part", () -> {
            WebBackForwardList list = web.copyBackForwardList();
            say("list " + list.getSize() + " at " + list.getCurrentIndex() + " " + list.getItemAtIndex(1).getTitle()
                    + " " + list.getCurrentItem().getUrl() + " " + list.getItemAtIndex(9));
            say("can " + web.canGoBack() + web.canGoForward() + web.canGoBackOrForward(-2)
                    + web.canGoBackOrForward(-4) + web.canGoBackOrForward(1));
            finished = () -> {
                say("back at " + web.getTitle() + " " + web.canGoForward() + " " + web.getOriginalUrl());
                finished = () -> {
                    say("reloaded " + web.getUrl());
                    web.clearHistory();
                    say("cleared " + web.canGoBack() + web.canGoForward() + web.copyBackForwardList().getSize());
                    next();
                };
                web.reload();
            };
            web.goBackOrForward(-2);
        })));
    }

    private void state() {
        open("kept", () -> {
            Bundle state = new Bundle();
            WebBackForwardList saved = web.saveState(state);
            other = make();
            WebBackForwardList restored = other.restoreState(state);
            say("state " + saved.getSize() + " " + restored.getSize() + " " + restored.getCurrentItem().getUrl());
            say("empty " + new WebView(this).saveState(new Bundle()) + " " + other.restoreState(new Bundle()));
            other.destroy();
            next();
        });
    }

    private void requests() {
        java.util.Map<String, String> headers = new java.util.HashMap<>();
        headers.put("X-Own", "header");
        finished = () -> evaluate("p.textContent", first -> {
            say("headers " + first);
            finished = () -> evaluate("p.textContent", second -> {
                say("post " + second);
                next();
            });
            web.postUrl(HOST + "post", "a=1".getBytes(StandardCharsets.UTF_8));
        });
        web.loadUrl(HOST + "headers", headers);
    }

    /** The last page is the answer to a form. It is loaded again only when the app wants it. */
    private void resend() {
        web.setWebViewClient(new Client() {
            private boolean isSecond;

            @Override
            public void onFormResubmission(WebView view, Message no, Message yes) {
                say("resend " + isSecond);
                (isSecond ? yes : no).sendToTarget();
                if (!isSecond) {
                    isSecond = true;
                    view.post(view::reload);
                }
            }
        });
        finished = () -> show("resent", "p.textContent");
        web.reload();
    }

    private void keys() {
        web.setWebViewClient(new Client() {
            @Override
            public void onUnhandledKeyEvent(WebView view, KeyEvent event) {
                say("unused key " + event.getKeyCode() + " " + event.getAction());
                if (event.getKeyCode() == KeyEvent.KEYCODE_9 && event.getAction() == KeyEvent.ACTION_UP) {
                    web.setWebViewClient(new Client());
                    show("typed", "i.value");
                }
            }
        });
        data("<input id=i><script>onkeydown = e => { if (e.key === '5') e.preventDefault() }</script>", () -> {
            web.requestFocus();
            press(KeyEvent.KEYCODE_1);
            press(KeyEvent.KEYCODE_5);
            evaluate("i.focus()", focused -> {
                press(KeyEvent.KEYCODE_3);
                evaluate("i.blur()", gone -> press(KeyEvent.KEYCODE_9));
            });
        });
    }

    private void press(int code) {
        web.dispatchKeyEvent(new KeyEvent(KeyEvent.ACTION_DOWN, code));
        web.dispatchKeyEvent(new KeyEvent(KeyEvent.ACTION_UP, code));
    }

    private String lastHit;

    /** Touches each line of a page, and asks what is there. */
    private void hits() {
        open("links", () -> hit(1));
    }

    private void hit(int line) {
        if (line > 5) {
            next();
            return;
        }
        float y = (line * 100 + 50) * getResources().getDisplayMetrics().density;
        long now = android.os.SystemClock.uptimeMillis();
        float x = line == 5 ? 5 : 20;
        web.dispatchTouchEvent(android.view.MotionEvent.obtain(now, now, android.view.MotionEvent.ACTION_DOWN, x, y, 0));
        web.dispatchTouchEvent(android.view.MotionEvent.obtain(now, now, android.view.MotionEvent.ACTION_CANCEL, x, y, 0));
        web.postDelayed(() -> answer(line, now), 200);
    }

    /** The answer comes from the page, and until then there is the one of the line before. */
    private void answer(int line, long asked) {
        WebView.HitTestResult result = web.getHitTestResult();
        String found = "hit " + result.getType() + " " + result.getExtra();
        if ((result.getType() == 0 || found.equals(lastHit)) && android.os.SystemClock.uptimeMillis() - asked < 5000) {
            web.postDelayed(() -> answer(line, asked), 50);
            return;
        }
        lastHit = found;
        say(found);
        hit(line + 1);
    }

    private static final class Counter {
        private int count;

        @JavascriptInterface
        public int add(int more) {
            count += more;
            return count;
        }

        @JavascriptInterface
        public String text(Object any) {
            return String.valueOf(any);
        }

        @JavascriptInterface
        public char letter(char c, byte b, short s, float f) {
            say("letters " + (int) c + " " + b + " " + s + " " + f);
            return 'x';
        }
    }

    private void objects() {
        say("null object " + thrown(() -> web.addJavascriptInterface(null, "none")));
        web.addJavascriptInterface(new Counter(), "$counter");
        evaluate("typeof $counter", before -> data("<p>objects", () -> evaluate(
                "[typeof $counter, $counter.add(2) + $counter.add(3), $counter.text('t'), $counter.text({}),"
                        + " (() => { const n = []; for (const x in $counter) n.push(x); return n.sort().join() })(), '' + $counter.letter(65, 300, 70000, 1.5)]", after -> {
                    say("before " + before + " after " + after);
                    web.removeJavascriptInterface("$counter");
                    finished = () -> show("removed", "typeof $counter");
                    web.reload();
                })));
    }

    private void ports() {
        data("<script>onmessage = e => { document.title = e.data + e.origin + e.ports.length;"
                + "if (e.ports[0]) e.ports[0].postMessage('from ' + e.data) }</script>", () -> {
            WebMessagePort[] first = web.createWebMessageChannel();
            WebMessagePort[] second = web.createWebMessageChannel();
            first[0].close();
            say("closed port " + thrown(() -> first[0].postMessage(new WebMessage("x"))) + " "
                    + thrown(() -> web.postWebMessage(new WebMessage("x", new WebMessagePort[] {first[0]}), Uri.EMPTY)));
            second[0].setWebMessageCallback(new WebMessagePort.WebMessageCallback() {
                @Override
                public void onMessage(WebMessagePort port, WebMessage message) {
                    say("port " + message.getData() + " "
                            + (Thread.currentThread() == getMainLooper().getThread()));
                    say("used port " + thrown(() ->
                            web.postWebMessage(new WebMessage("x", new WebMessagePort[] {second[1]}), Uri.EMPTY)));
                    show("window", "document.title");
                }
            }, new Handler(getMainLooper()));
            web.postWebMessage(new WebMessage("wrong"), Uri.parse("https://other.test"));
            web.postWebMessage(new WebMessage("hello", new WebMessagePort[] {second[1]}), Uri.EMPTY);
        });
    }

    private void windows() {
        web.getSettings().setSupportMultipleWindows(true);
        web.getSettings().setJavaScriptCanOpenWindowsAutomatically(true);
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, Message result) {
                say("window dialog " + isDialog);
                other = make();
                other.setWebChromeClient(new WebChromeClient() {
                    @Override
                    public void onCloseWindow(WebView window) {
                        say("closes " + (window == other));
                        other.destroy();
                        next();
                    }
                });
                finished = () -> {
                    say("opened " + other.getTitle());
                    evaluate("child.close()", closed -> { });
                };
                ((WebView.WebViewTransport) result.obj).setWebView(other);
                result.sendToTarget();
                return true;
            }
        });
        evaluate("globalThis.child = open('/child'); child !== null", opened -> say("open " + opened));
    }

    private void dialogs() {
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onJsAlert(WebView view, String url, String message, JsResult result) {
                say("alert " + url + " " + message);
                result.confirm();
                return true;
            }

            @Override
            public boolean onJsConfirm(WebView view, String url, String message, JsResult result) {
                result.cancel();
                return true;
            }
        });
        show("answers", "[alert('One') === undefined, confirm('?')]");
    }

    private void files() {
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> paths, FileChooserParams params) {
                say("chooser " + params.getMode() + " " + String.join(",", params.getAcceptTypes()) + " "
                        + params.isCaptureEnabled() + " " + params.createIntent().getType());
                java.io.File file = new java.io.File(getCacheDir(), "chosen.txt");
                try {
                    java.nio.file.Files.write(file.toPath(), "chosen words".getBytes(StandardCharsets.UTF_8));
                } catch (java.io.IOException e) {
                    say("no file " + e);
                }
                paths.onReceiveValue(new Uri[] {Uri.fromFile(file)});
                return true;
            }

            @Override
            public void onReceivedTitle(WebView view, String title) {
                if (title.startsWith("read")) {
                    say(title);
                    next();
                }
            }
        });
        data("<body style='margin:0'><input type=file accept='text/plain,.md' style='display:block;height:200px;width:100%'"
                + " onchange=\"files[0].text().then(t => document.title = 'read ' + files[0].name + ' ' + t)\">", () -> {
            long now = android.os.SystemClock.uptimeMillis();
            web.dispatchTouchEvent(android.view.MotionEvent.obtain(now, now, android.view.MotionEvent.ACTION_DOWN, 60, 260, 0));
            web.dispatchTouchEvent(android.view.MotionEvent.obtain(now, now + 50, android.view.MotionEvent.ACTION_UP, 60, 260, 0));
        });
    }

    private void position() {
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onGeolocationPermissionsShowPrompt(String origin, GeolocationPermissions.Callback callback) {
                say("position for " + origin);
                callback.invoke(origin, false, false);
            }

            @Override
            public void onReceivedTitle(WebView view, String title) {
                if (title.startsWith("place")) {
                    say(title);
                    next();
                }
            }
        });
        evaluate("navigator.geolocation.getCurrentPosition(p => document.title = 'place known',"
                + " e => document.title = 'place error ' + e.code)", started -> { });
    }

    private void permissions() {
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onPermissionRequest(PermissionRequest request) {
                say("wants " + String.join(",", request.getResources()) + " " + request.getOrigin());
                request.deny();
            }

            @Override
            public void onReceivedTitle(WebView view, String title) {
                if (title.startsWith("camera")) {
                    say(title);
                    next();
                }
            }
        });
        evaluate("navigator.mediaDevices.getUserMedia({video: true}).then(s => document.title = 'camera on',"
                + " e => document.title = 'camera ' + e.name)", started -> { });
    }

    private void cookies() {
        web.setWebChromeClient(null);
        CookieManager cookies = CookieManager.getInstance();
        cookies.removeAllCookies(null);
        say("cookies " + cookies.acceptCookie() + cookies.hasCookies() + cookies.acceptThirdPartyCookies(web)
                + CookieManager.allowFileSchemeCookies() + " " + cookies.getCookie(HOST));
        cookies.setCookie(HOST, "session=1");
        cookies.setCookie(HOST, "lasting=2; Max-Age=600; HttpOnly");
        cookies.setCookie(HOST + "deep/", "deep=3; Path=/deep");
        cookies.setCookie(HOST, "old=4; Expires=Thu, 01 Jan 1970 00:00:01 GMT");
        say("top " + cookies.getCookie(HOST) + " deep " + cookies.getCookie(HOST + "deep/x") + " other "
                + cookies.getCookie("https://other.test/"));
        open("cookies", () -> evaluate("document.cookie", seen -> {
            say("seen " + seen);
            cookies.removeSessionCookies(gone -> {
                say("session gone " + gone + " " + cookies.getCookie(HOST));
                cookies.removeAllCookies(all -> {
                    say("all gone " + all + " " + cookies.hasCookies());
                    next();
                });
            });
        }));
    }

    private void storage() {
        evaluate("localStorage", off -> {
            say("storage off " + off);
            web.getSettings().setDomStorageEnabled(true);
            open("storage", () -> evaluate("localStorage.setItem('k', 'v'); localStorage.length", on -> {
                say("storage on " + on);
                WebStorage.getInstance().deleteAllData();
                open("storage", () -> show("deleted", "localStorage.length"));
            }));
        });
    }

    private void network() {
        web.setNetworkAvailable(false);
        evaluate("navigator.onLine", off -> {
            web.setNetworkAvailable(true);
            evaluate("navigator.onLine", on -> {
                say("on line " + off + " " + on);
                web.getSettings().setJavaScriptEnabled(false);
                data("<title>quiet</title><script>document.title = 'loud'</script>", () -> {
                    say("scripts off " + web.getTitle());
                    web.getSettings().setJavaScriptEnabled(true);
                    next();
                });
            });
        });
    }

    private void provider() {
        finished = () -> {
            say("content " + web.getTitle());
            next();
        };
        web.loadUrl("content://com.bareapk.webkit.pages/page");
    }

    private void zoom() {
        web.getSettings().setBuiltInZoomControls(true);
        data("<p>zoom", () -> {
            say("can zoom " + web.canZoomIn() + web.canZoomOut());
            web.zoomBy(2);
            web.postDelayed(() -> evaluate("Math.round(visualViewport.scale * 10) / 10", scale -> {
                float density = getResources().getDisplayMetrics().density;
                say("zoomed " + scale + " " + Math.round(web.getScale() / density * 10) / 10f + web.canZoomOut());
                next();
            }), 1500);
        });
    }

    /** A server of the app itself, as those apps have it whose pages come from {@code localhost}. */
    private void server() {
        java.net.ServerSocket server;
        try {
            server = new java.net.ServerSocket(0, 5, java.net.InetAddress.getLoopbackAddress());
        } catch (java.io.IOException e) {
            say("no server " + e);
            next();
            return;
        }
        new Thread(() -> serve(server)).start();
        String url = "http://localhost:" + server.getLocalPort();
        finished = () -> evaluate("words", words -> {
            say("server " + web.getTitle() + " " + words);
            try {
                server.close();
            } catch (java.io.IOException e) {
                say("server stays " + e);
            }
            next();
        });
        web.setWebViewClient(new Client() {
            @Override
            public void onReceivedLoginRequest(WebView view, String realm, String account, String arguments) {
                say("offer " + realm + " " + account + " " + arguments);
            }
        });
        web.loadUrl(url + "/first");
    }

    private static void serve(java.net.ServerSocket server) {
        try {
            while (true) {
                try (java.net.Socket one = server.accept()) {
                    java.io.BufferedReader in = new java.io.BufferedReader(
                            new java.io.InputStreamReader(one.getInputStream(), StandardCharsets.UTF_8));
                    String line = in.readLine();
                    String next = line;
                    while (next != null && !next.isEmpty()) {
                        next = in.readLine();
                    }
                    if (line == null) {
                        continue;
                    }
                    String path = line.split(" ")[1];
                    byte[] body = (path.equals("/more.js") ? "globalThis.words = 'from ' + location.hostname"
                            : "<title>" + path + "</title><script src='/more.js'></script>").getBytes(StandardCharsets.UTF_8);
                    String head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: "
                            + (path.endsWith(".js") ? "text/javascript" : "text/html")
                            + (path.equals("/first") ? "\r\nX-Auto-Login: realm=com.test&account=a%40b.c&args=x" : "")
                            + "\r\nContent-Length: " + body.length + "\r\n\r\n";
                    one.getOutputStream().write(head.getBytes(StandardCharsets.UTF_8));
                    one.getOutputStream().write(body);
                }
            }
        } catch (java.io.IOException e) {
            // The server was closed.
        }
    }

    private void library() {
        try {
            Library library = new Library(Webkit::say);
            library.prepare(web);
            web.setWebChromeClient(new WebChromeClient() {
                @Override
                public void onReceivedTitle(WebView view, String title) {
                    if (title.startsWith("early")) {
                        say(title);
                        web.setWebChromeClient(null);
                        library.whenDrawn(web, Webkit.this::next);
                    }
                }
            });
            data("<script>own.onmessage = e => document.title = early + ' ' + e.data + ' ' + typeof far;"
                    + "own.postMessage('to app')</script>", () -> { });
        } catch (ReflectiveOperationException e) {
            say("no library " + e);
            next();
        }
    }

    private void printing() {
        android.print.PrintAttributes paper = new android.print.PrintAttributes.Builder()
                .setMediaSize(android.print.PrintAttributes.MediaSize.ISO_A4)
                .setResolution(new android.print.PrintAttributes.Resolution("one", "one", 300, 300))
                .setMinMargins(android.print.PrintAttributes.Margins.NO_MARGINS).build();
        android.print.PdfPrint.write(web.createPrintDocumentAdapter("Paper"), paper,
                new java.io.File(getCacheDir(), "page.pdf"), text -> {
                    say(text);
                    next();
                });
    }

    private void ending() {
        web.stopLoading();
        column.removeView(web);
        web.destroy();
        say("destroyed " + web.getUrl() + " " + web.getTitle() + " " + web.canGoBack());
        next();
    }
}
