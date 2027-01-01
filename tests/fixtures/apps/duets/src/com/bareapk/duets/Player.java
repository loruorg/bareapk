package com.bareapk.duets;

import android.app.Service;
import android.app.UiModeManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.location.Location;
import android.location.LocationManager;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.os.Process;
import java.util.List;

/** Plays in a process of its own, as most music apps do. The app controls it from outside. */
public class Player extends Service {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private MediaSession session;

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        session = new MediaSession(this, "duets");
        session.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() {
                Duets.say("told to play");
                state(PlaybackState.STATE_PLAYING);
            }

            @Override public void onCustomAction(String action, android.os.Bundle extras) {
                Duets.say("told to " + action);
                if (action.equals("look")) look(); else handler.post(() -> Process.killProcess(Process.myPid()));
            }
        }, handler);
        session.setMetadata(new MediaMetadata.Builder().putString(MediaMetadata.METADATA_KEY_TITLE, "Song").build());
        state(PlaybackState.STATE_PAUSED);
        session.setActive(true);
        AudioManager sound = getSystemService(AudioManager.class);
        sound.setStreamVolume(AudioManager.STREAM_MUSIC, 5, 0);
        sound.requestAudioFocus(new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
                .setOnAudioFocusChangeListener(change -> Duets.say("focus " + change), handler).build());
        tell("plays");
        return START_NOT_STICKY;
    }

    private void state(int state) {
        long actions = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE;
        session.setPlaybackState(new PlaybackState.Builder().setActions(actions).setState(state, 0, 1).build());
    }

    private void tell(String what) {
        Intent intent = new Intent(Duets.STEP).setPackage(getPackageName()).putExtra("what", what);
        sendBroadcast(intent.putExtra("token", session.getSessionToken()));
    }

    /** What the other process has set, and the place of the device. */
    private void look() {
        List<ShortcutInfo> all = getSystemService(ShortcutManager.class).getDynamicShortcuts();
        Duets.say("shortcut " + all.get(0).getId() + " of " + all.size());
        Duets.say("awake " + getSystemService(PowerManager.class).isInteractive() + ", kind "
                + getSystemService(UiModeManager.class).getCurrentModeType());
        LocationManager places = getSystemService(LocationManager.class);
        places.requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0, (Location place) -> {
            Duets.say("place " + place.getLatitude() + " " + place.getLongitude());
            tell("placed");
        }, Looper.getMainLooper());
        Duets.say("waits for a place");
    }

    @Override public IBinder onBind(Intent intent) {
        return null;
    }
}
