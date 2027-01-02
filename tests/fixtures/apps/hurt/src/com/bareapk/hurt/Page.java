package com.bareapk.hurt;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import android.widget.TextView;

/** Ends its process as a tool asks. A tool that controls the device must not notice more than that the page is gone. */
public class Page extends Activity {
    private static int pages;

    private TextView text;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        pages++;
        text = new TextView(this);
        setContentView(text);
        show("page " + pages);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        switch (String.valueOf(intent.getStringExtra("how"))) {
            case "throw":
                throw new IllegalStateException("as the tool wants it");
            case "exit":
                System.exit(3);
                break;
            case "kill":
                Process.killProcess(Process.myPid());
                break;
            default:
                show("nothing happens");
        }
        show("the process goes on");
    }

    private void show(String what) {
        Log.i("Hurt", what);
        text.setText(what);
    }
}
