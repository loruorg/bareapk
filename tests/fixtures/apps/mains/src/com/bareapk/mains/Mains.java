package com.bareapk.mains;

import android.app.Activity;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import android.view.KeyEvent;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;

/** Starts a program of Java as a process of its own, and hears the keys that another one presses. */
public class Mains extends Activity {
    static boolean wasHere;
    private static AudioTrack tone;

    static void say(String text) {
        Log.i("Mains", text);
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        wasHere = true;
        say("the app is there");
        new Thread(this::run).start();
    }

    private void run() {
        ProcessBuilder command = new ProcessBuilder("app_process", "/", Tool.class.getName(), "who", String.valueOf(Process.myUid()));
        command.environment().put("CLASSPATH", getPackageCodePath());
        command.redirectErrorStream(true);
        try {
            java.lang.Process process = command.start();
            process.getOutputStream().close();
            say("its own program says " + text(process.getInputStream()) + ", code " + process.waitFor());
        } catch (IOException | InterruptedException e) {
            say("its own program is lost, " + e);
        }
    }

    private static String text(InputStream from) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        for (int b = from.read(); b >= 0; b = from.read()) out.write(b);
        return out.toString("UTF-8").trim();
    }

    /** A tone of 500 Hz that goes on until the process ends. */
    private static void play() {
        short[] wave = new short[48_000];
        for (int n = 0; n < wave.length; n++) wave[n] = (short) (16_000 * Math.sin(2 * Math.PI * 500 * n / wave.length));
        AudioFormat format = new AudioFormat.Builder().setSampleRate(wave.length).setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build();
        tone = new AudioTrack.Builder().setAudioFormat(format).setTransferMode(AudioTrack.MODE_STATIC).setBufferSizeInBytes(2 * wave.length).build();
        tone.write(wave, 0, wave.length);
        tone.setLoopPoints(0, wave.length, -1);
        tone.play();
    }

    @Override public boolean onKeyDown(int code, KeyEvent event) {
        if (code == KeyEvent.KEYCODE_POUND) {
            if (tone == null) play();
            return true;
        }
        // An app has no right to see the screen. The system does not say so, and the listener waits in vain.
        say("key " + KeyEvent.keyCodeToString(code) + ", " + Tool.picture());
        return true;
    }
}
