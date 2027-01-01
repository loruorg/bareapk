package com.bareapk.rooms;

import static com.bareapk.rooms.House.say;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.widget.TextView;
import java.io.FileOutputStream;
import java.io.IOException;

/** Opens activities of another process, one after the other, and hears how each of them ends. */
public class Hall extends Activity {
    private static final String[] WAYS = {"win", "text", "mouse", "crash", "die", "back"};
    private int way;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView view = new TextView(this);
        view.setText("the hall");
        view.setBackgroundColor(Color.BLUE);
        setContentView(view);
        House.opened = 10;
        play();
    }

    private void play() {
        startActivityForResult(new Intent(this, Game.class).putExtra("way", WAYS[way]).putExtra("pid", Process.myPid()), way);
    }

    @Override protected void onActivityResult(int request, int code, Intent data) {
        say(WAYS[request] + " gives " + code + " " + (data == null ? "nothing" : data.getStringExtra("points")) + ", opened " + House.opened);
        way = request + 1;
    }

    @Override protected void onResume() {
        super.onResume();
        say("hall is in front");
        // Its window comes first, so that each step begins from the same picture.
        if (way > 0) new Handler(Looper.getMainLooper()).postDelayed(this::next, 300);
    }

    private void next() {
        if (way < WAYS.length) {
            play();
        } else if (way++ == WAYS.length) {
            startActivity(new Intent(this, Glass.class));
        } else {
            // The other process goes on without this one, and no thread is left here.
            new Thread(this::write).start();
            startActivity(new Intent(this, Glass.class).putExtra("pid", Process.myPid()));
            Process.killProcess(Process.myPid());
        }
    }

    private void write() {
        try (FileOutputStream out = openFileOutput("noise", MODE_APPEND)) {
            while (true) {
                out.write('a');
                Thread.sleep(5);
            }
        } catch (IOException | InterruptedException e) {
            throw new IllegalStateException(e);
        }
    }

    @Override protected void onPause() {
        super.onPause();
        if (way > WAYS.length) say("hall pauses");
    }

    @Override protected void onStop() {
        super.onStop();
        if (way > WAYS.length) say("hall stops");
    }
}
