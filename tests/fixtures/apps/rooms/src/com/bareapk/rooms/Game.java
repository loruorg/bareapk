package com.bareapk.rooms;

import static com.bareapk.rooms.House.say;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.Process;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;

/** Lives in a process of its own, and ends in the way that the other one names. */
public class Game extends Activity implements TextWatcher {
    private String way;
    private boolean isDrawn;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        way = getIntent().getStringExtra("way");
        boolean isOther = getIntent().getIntExtra("pid", 0) != Process.myPid();
        say("game to " + way + " in " + House.shortName() + ", opened " + ++House.opened + ", other number " + isOther
                + ", for " + getCallingActivity().getShortClassName() + ", task root " + isTaskRoot());
        LinearLayout all = new LinearLayout(this);
        all.setOrientation(LinearLayout.VERTICAL);
        EditText name = new EditText(this);
        name.addTextChangedListener(this);
        all.addView(name);
        Button button = new Button(this);
        button.setText("End it");
        button.setOnClickListener(this::end);
        all.addView(button, new LinearLayout.LayoutParams(-1, -1));
        setContentView(all);
        name.requestFocus();
        name.setOnCapturedPointerListener((view, event) -> {
            say("the mouse goes " + event.getX() + " " + event.getY());
            view.releasePointerCapture();
            return true;
        });
    }

    @Override public void onWindowFocusChanged(boolean has) {
        if (has && !isDrawn) say("game is ready");
        if (has && !isDrawn && way.equals("mouse")) getCurrentFocus().requestPointerCapture();
        isDrawn |= has;
    }

    @Override public void onPointerCaptureChanged(boolean has) {
        say("the mouse is mine " + has);
        // Another thread types, as some apps do it with their own windows.
        if (!has) new Thread(() -> new Instrumentation().sendStringSync("k")).start();
    }

    private void end(View view) {
        say("a touch to " + way);
        switch (way) {
            case "crash" -> throw new IllegalStateException("on purpose");
            case "die" -> Process.killProcess(Process.myPid());
            default -> finishWith("7");
        }
    }

    private void finishWith(String points) {
        setResult(5, new Intent().putExtra("points", points));
        finish();
    }

    @Override public void afterTextChanged(Editable text) {
        say("text " + text);
        if (way.equals("text") || way.equals("mouse")) finishWith(text.toString());
    }

    @Override public void beforeTextChanged(CharSequence text, int start, int count, int after) {}

    @Override public void onTextChanged(CharSequence text, int start, int before, int count) {}
}
