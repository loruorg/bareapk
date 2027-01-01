package com.bareapk.looks;

import android.app.Activity;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Looks for its own page where the tools of a computer look for it. The app can be debugged, so they may from the start. */
public class Looks extends Activity {
    private static final Pattern TITLE = Pattern.compile("\"title\"\\s*:\\s*\"([^\"]*)\"");
    private boolean looked;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        WebView web = new WebView(this);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageFinished(WebView view, String url) {
                if (!looked) {
                    looked = true;
                    new Thread(Looks.this::look).start();
                }
            }
        });
        setContentView(web);
        web.loadData("<title>Guava</title><p>A page", "text/html", "utf-8");
    }

    private void look() {
        say("before");
        runOnUiThread(() -> {
            WebView.setWebContentsDebuggingEnabled(false);
            new Thread(() -> say("after")).start();
        });
    }

    private static void say(String when) {
        String answer;
        try (LocalSocket socket = new LocalSocket()) {
            socket.connect(new LocalSocketAddress("webview_devtools_remote_" + Process.myPid()));
            String ask = "GET /json/list HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            socket.getOutputStream().write(ask.getBytes(StandardCharsets.US_ASCII));
            answer = read(socket.getInputStream());
        } catch (IOException e) {
            Log.i("Looks", when + " nobody is there");
            return;
        }
        Matcher title = TITLE.matcher(answer);
        Log.i("Looks", when + " " + answer.split("\r\n")[0] + " " + (title.find() ? title.group(1) : "no page"));
    }

    private static String read(InputStream from) throws IOException {
        ByteArrayOutputStream all = new ByteArrayOutputStream();
        byte[] block = new byte[4096];
        for (int count = from.read(block); count > 0; count = from.read(block)) {
            all.write(block, 0, count);
        }
        return new String(all.toByteArray(), StandardCharsets.UTF_8);
    }
}
