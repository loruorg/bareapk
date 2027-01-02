package com.bareapk.hearth;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

/** A home screen that ends itself. A phone shows it again each time, because behind it is nothing. */
public class Hearth extends Activity {
    private static int made;

    private static void say(String text) {
        Log.i("Hearth", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        say("home " + ++made + " is made");
        TextView text = new TextView(this);
        text.setText("Home");
        text.setOnClickListener(view -> finish());
        setContentView(text);
        if (made == 1) startActivity(new Intent(this, Settings.class));
        // Nobody can wait for a home screen that never comes.
        if (made == 4) finish();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        say("home " + made + " ends for " + intent.getCategories());
        finish();
    }

    @Override
    public void onWindowFocusChanged(boolean has) {
        if (has && made > 1 && !isFinishing()) say("home " + made + " is seen");
    }

    /** Another screen over the first one. */
    public static class Settings extends Activity {
        @Override
        protected void onCreate(Bundle state) {
            super.onCreate(state);
            TextView text = new TextView(this);
            text.setText("Settings");
            setContentView(text);
        }

        @Override
        public void onWindowFocusChanged(boolean has) {
            if (has) say("settings are seen");
        }
    }
}
