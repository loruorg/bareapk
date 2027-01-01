package com.example.facts;

import android.app.Activity;
import android.content.pm.PackageInfo;
import android.util.DisplayMetrics;
import android.webkit.ConsoleMessage;
import android.webkit.GeolocationPermissions;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebSettings;
import android.webkit.WebView;
import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** The same questions in a web page. */
final class Page {
    /** A page has most of its functions only at a safe address. */
    private static final String ADDRESS = "https://facts.example/";
    private static final long PATIENCE = 60;

    /** The page that is open, and when it began. */
    private static volatile WebView shown;
    private static volatile long began;

    private final Table table;
    private final Activity activity;
    private final CountDownLatch done = new CountDownLatch(1);

    private Page(Table table, Activity activity) {
        this.table = table;
        this.activity = activity;
    }

    @JavascriptInterface
    public void say(String fact, String way, String answer) {
        if (fact.equals("screen.size")) {
            // A page counts in whole units of CSS, so it can be wrong by as many pixels as a unit has.
            String[] sides = answer.split("x");
            DisplayMetrics real = new DisplayMetrics();
            activity.getDisplay().getRealMetrics(real);
            int width = Math.min(real.widthPixels, real.heightPixels);
            int height = Math.max(real.widthPixels, real.heightPixels);
            boolean isSame = Math.abs(Integer.parseInt(sides[0]) - width) <= real.density && Math.abs(Integer.parseInt(sides[1]) - height) <= real.density;
            table.ask(fact, way, () -> isSame ? width + "x" + height : answer);
        } else if (fact.equals("clock.now")) {
            table.ask("clock.apart", way, () -> Math.round((Double.parseDouble(answer) - System.currentTimeMillis()) / 5000.0));
        } else {
            table.ask(fact, way, () -> answer);
        }
    }

    @JavascriptInterface
    public void agent(String way, String agent) {
        Phone.agent(table, way, () -> agent);
        version(table, way, agent);
    }

    @JavascriptInterface
    public void done() {
        done.countDown();
    }

    private static void version(Table table, String way, String agent) {
        table.ask("web.browser_version", way, () -> {
            String[] parts = agent.split("Chrome/");
            return parts.length < 2 ? null : parts[1].split(" ")[0];
        });
    }

    static void ask(Table table, Activity activity) throws Exception {
        Page page = new Page(table, activity);
        PackageInfo owner = WebView.getCurrentWebViewPackage();
        table.ask("web.browser_version", "getCurrentWebViewPackage", () -> owner == null ? null : owner.versionName);
        String agent = WebSettings.getDefaultUserAgent(activity);
        table.ask("web.user_agent", "getDefaultUserAgent", () -> agent);
        page.agent("getDefaultUserAgent", agent);
        String text;
        try (InputStream in = activity.getAssets().open("page.html")) {
            text = Ways.read(in);
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
        origin(table, activity);
        activity.runOnUiThread(() -> page.open(text));
        boolean isDone = page.done.await(PATIENCE, TimeUnit.SECONDS);
        table.ask("web.page", "done", () -> isDone);
    }

    /** When an open page began. A new time on the clock does not change that. */
    private static void origin(Table table, Activity activity) throws InterruptedException {
        WebView before = shown;
        if (before == null) {
            return;
        }
        CountDownLatch said = new CountDownLatch(1);
        activity.runOnUiThread(() -> before.evaluateJavascript("performance.timeOrigin", now -> {
            table.ask("clock.page_began", "performance.timeOrigin", () -> Math.round(Double.parseDouble(now)));
            said.countDown();
        }));
        said.await(PATIENCE, TimeUnit.SECONDS);
        table.ask("clock.page_began", "the same, at its start", () -> began);
    }

    @JavascriptInterface
    public void began(double time) {
        began = Math.round(time);
    }

    private void open(String text) {
        WebView web = new WebView(activity);
        shown = web;
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setGeolocationEnabled(true);
        table.ask("web.user_agent", "WebSettings", settings::getUserAgentString);
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onGeolocationPermissionsShowPrompt(String origin, GeolocationPermissions.Callback callback) {
                callback.invoke(origin, true, false);
            }

            @Override
            public boolean onConsoleMessage(ConsoleMessage message) {
                table.text("console of the page", message::message);
                return true;
            }
        });
        web.addJavascriptInterface(this, "host");
        activity.setContentView(web);
        web.loadDataWithBaseURL(ADDRESS, text, "text/html", "utf-8", null);
    }
}
