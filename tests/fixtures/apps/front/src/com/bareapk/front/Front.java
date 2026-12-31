package com.bareapk.front;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;

/** A splash screen: it opens the game and ends. With another action it stays. */
public class Front extends Activity {
    private static int games;

    static void log(String text) {
        Log.i("Front", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        String action = getIntent().getAction();
        log("splash " + action);
        if (Intent.ACTION_MAIN.equals(action)) {
            startActivity(new Intent(this, Game.class).putExtra("number", ++games));
            finish();
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        log("splash again " + intent.getAction());
    }

    @Override
    protected void onStop() {
        super.onStop();
        if (!isFinishing()) {
            log("splash stop");
        }
    }
}
