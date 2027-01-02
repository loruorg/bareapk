package com.bareapk.duets;

import android.app.Activity;
import android.app.Application;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaController;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Bundle;
import android.util.Log;
import java.util.Collections;
import java.util.TreeSet;

/** Controls a player in another process, and hears what becomes of it. */
public class Duets extends Activity {
    static final String STEP = "com.bareapk.duets.STEP";

    private MediaController controller;
    /** What this process hears when the player dies, in any order. */
    private final TreeSet<String> ends = new TreeSet<>();

    static void say(String text) {
        Log.i("Duets", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        ShortcutInfo one = new ShortcutInfo.Builder(this, "one").setShortLabel("One")
                .setIntent(new Intent(Intent.ACTION_VIEW).setClass(this, Duets.class)).build();
        getSystemService(ShortcutManager.class).setDynamicShortcuts(Collections.singletonList(one));
        registerReceiver(new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                if (intent.getStringExtra("what").equals("plays")) {
                    control(intent.getParcelableExtra("token"));
                } else {
                    controller.getTransportControls().sendCustomAction("end", null);
                }
            }
        }, new IntentFilter(STEP));
        AudioManager sound = getSystemService(AudioManager.class);
        sound.requestAudioFocus(new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setOnAudioFocusChangeListener(change -> {
                    if (change == AudioManager.AUDIOFOCUS_GAIN) end("focus is back"); else say("focus " + change);
                }).build());
        startService(new Intent(this, Player.class));
    }

    private void end(String what) {
        ends.add(what);
        if (ends.size() == 2) say(ends.toString());
    }

    private void control(MediaSession.Token token) {
        controller = new MediaController(this, token);
        say("title " + controller.getMetadata().getString(MediaMetadata.METADATA_KEY_TITLE) + ", state "
                + controller.getPlaybackState().getState() + ", of " + controller.getPackageName() + ", volume "
                + getSystemService(AudioManager.class).getStreamVolume(AudioManager.STREAM_MUSIC));
        controller.registerCallback(new MediaController.Callback() {
            @Override public void onPlaybackStateChanged(PlaybackState state) {
                say("now state " + state.getState());
                controller.getTransportControls().sendCustomAction("look", null);
            }

            @Override public void onSessionDestroyed() {
                end("player is gone");
            }
        });
        controller.getTransportControls().play();
    }
}
