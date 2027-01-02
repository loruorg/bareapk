package com.bareapk.steady;

import android.app.Activity;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;

/** Plays four tones at once, one through each way that an app has, while other threads collect garbage all the time. */
public class Steady extends Activity {
    static final int RATE = 48000;
    /** 10 ms. */
    private static final int BLOCK = 480;

    /** The threads that collect write here, so that nobody leaves their work out. */
    static volatile Object kept;
    private volatile boolean ended;
    private int raised, usual;
    private long frames;

    static {
        System.loadLibrary("steady");
    }

    /** `lateBlock` is the number of frames that machine code makes at once when it shall be late, or 0. */
    private static native boolean start(int lateBlock);

    /** The rate of all tones, and the frames that machine code makes at once. */
    static native void choose(int rate, int block);

    /** Turns of the app for the callback, the buffers and the writes of machine code. */
    private static native int[] stop();

    long seconds() {
        return 1;
    }

    int lateBlock() {
        return 0;
    }

    /** The rate of the sound. */
    int rate() {
        return RATE;
    }

    /** Starts the tones of machine code. */
    boolean startMachineCode() throws Exception {
        return start(lateBlock());
    }

    /** Plays 400 Hz until the end. */
    void play() throws Exception {
        playTrack();
    }

    boolean hasEnded() {
        return ended;
    }

    static void log(String text) {
        Log.i("Steady", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(this::run).start();
    }

    private void run() {
        try {
            Thread track = new Thread(this::playFirst, "track");
            Thread garbage = new Thread(this::collect, "garbage");
            track.start();
            log("machine code " + startMachineCode());
            garbage.start();
            Thread.sleep(seconds() * 1000);
            ended = true;
            track.join();
            garbage.join();
            int[] made = stop();
            log("priority " + raised + " then " + usual);
            log("track " + (frames >= RATE / 2 ? "ok" : frames + " frames"));
            log("aaudio " + (made[0] >= 50 ? "ok" : made[0] + " turns"));
            log("opensl " + (made[1] >= 50 ? "ok" : made[1] + " turns"));
            log("writes " + (made[2] >= 50 ? "ok" : made[2] + " turns"));
            log("done");
        } catch (Throwable t) {
            log("failed: " + t);
        }
    }

    private void playFirst() {
        try {
            play();
        } catch (Exception e) {
            log("failed: " + e);
        }
    }

    /** From a thread with the priority of sound. */
    private void playTrack() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO);
        int rate = rate();
        AudioFormat format = new AudioFormat.Builder().setSampleRate(rate).setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).build();
        int smallest = AudioTrack.getMinBufferSize(rate, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT);
        AudioTrack track = new AudioTrack.Builder().setAudioFormat(format).setBufferSizeInBytes(smallest)
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).build()).build();
        track.play();
        raised = Process.getThreadPriority(Process.myTid());
        long at = 0;
        while (!ended) {
            short[] block = new short[2 * BLOCK];
            for (int i = 0; i < BLOCK; i++, at++) {
                block[2 * i] = block[2 * i + 1] = (short) (6000 * Math.sin(at % rate * 400 % rate * 2 * Math.PI / rate));
            }
            if (track.write(block, 0, block.length) != block.length) {
                log("write failed");
                return;
            }
        }
        track.stop();
        track.release();
        Process.setThreadPriority(Process.THREAD_PRIORITY_DEFAULT);
        usual = Process.getThreadPriority(Process.myTid());
        frames = at;
    }

    private void collect() {
        Object[] some = new Object[4096];
        // Somebody may listen for hours, and 32 bits are full after minutes.
        for (long i = 0; !ended; i++) {
            some[(int) (i % some.length)] = new byte[1024];
            if (i % 20000 == 0) {
                kept = some.clone();
                System.gc();
            }
        }
    }
}
