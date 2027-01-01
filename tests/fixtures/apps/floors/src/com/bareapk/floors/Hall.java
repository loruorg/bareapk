package com.bareapk.floors;

import static com.bareapk.floors.House.say;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.widget.TextView;

/** Its process ends while an activity of another one is in front, and a phone makes it again when that one is done. */
public class Hall extends Activity {
    private static final String[] WAYS = {"crash", "leave", "hang"};
    /** The system has the state of the hall. */
    static boolean hasStopped;
    private int round;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        round = state == null ? 0 : state.getInt("round");
        say("hall " + ++House.opened + " in " + House.shortName() + ", round " + round + ", new " + (state == null));
        TextView view = new TextView(this);
        view.setText("the hall");
        setContentView(view);
        if (state == null) play();
    }

    private void play() {
        startActivityForResult(new Intent(this, Game.class).putExtra("way", WAYS[round]).putExtra("pid", Process.myPid()), round);
    }

    @Override public void onWindowFocusChanged(boolean has) {
        if (has && round == WAYS.length) say("hall is in front");
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("round", round + 1);
    }

    @Override protected void onStop() {
        super.onStop();
        // The state goes to the system in the next message.
        new Handler(Looper.getMainLooper()).postDelayed(this::end, 100);
    }

    private void end() {
        hasStopped = true;
        switch (round < WAYS.length ? WAYS[round] : "") {
            case "leave" -> Process.killProcess(Process.myPid());
            case "hang" -> {
                new Thread(() -> {
                    SystemClock.sleep(100);
                    Process.killProcess(Process.myPid());
                }).start();
                synchronized (Hall.class) {
                    while (true) Thread.yield();
                }
            }
            default -> {}
        }
    }

    @Override protected void onActivityResult(int request, int code, Intent data) {
        say(WAYS[request] + " gives " + code + " " + (data == null ? "nothing" : data.getStringExtra("points")));
        if (round < WAYS.length) play();
    }
}
