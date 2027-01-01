package com.bareapk.steady;

import android.media.MediaPlayer;
import android.media.SoundPool;
import java.io.File;
import java.io.FileOutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.CountDownLatch;

/** The same tones from the other ways: `SoundPool`, `MediaPlayer`, and callbacks of machine code that ask Java code. */
public class Others extends Endless {
    /** Longer than somebody listens. */
    private static final int MINUTES = 11;

    /** Nobody else holds it. */
    private MediaPlayer player;

    private static native boolean startWithJava();

    /** Machine code calls this from the threads that want sound. */
    static short[] sound(int frames, long at, int hertz) {
        short[] out = new short[frames];
        for (int i = 0; i < frames; i++) {
            out[i] = (short) (6000 * Math.sin((at + i) % RATE * hertz % RATE * 2 * Math.PI / RATE));
        }
        return out;
    }

    /** A file with a tone in one channel. */
    private File file(int hertz, int seconds) throws Exception {
        ByteBuffer second = ByteBuffer.allocate(2 * RATE).order(ByteOrder.LITTLE_ENDIAN);
        second.asShortBuffer().put(sound(RATE, 0, hertz));
        int length = second.capacity() * seconds;
        ByteBuffer head = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN);
        head.put("RIFF".getBytes()).putInt(36 + length).put("WAVEfmt ".getBytes()).putInt(16).putShort((short) 1).putShort((short) 1);
        head.putInt(RATE).putInt(2 * RATE).putShort((short) 2).putShort((short) 16).put("data".getBytes()).putInt(length);
        File file = new File(getCacheDir(), hertz + ".wav");
        try (FileOutputStream out = new FileOutputStream(file)) {
            out.write(head.array());
            for (int i = 0; i < seconds; i++) out.write(second.array());
        }
        return file;
    }

    @Override
    boolean startMachineCode() throws Exception {
        player = new MediaPlayer();
        player.setDataSource(file(3600, 60 * MINUTES).getPath());
        player.prepare();
        player.start();
        return startWithJava();
    }

    /** One second again and again. It has whole waves, so nobody hears where it begins. */
    @Override
    void play() throws Exception {
        SoundPool pool = new SoundPool.Builder().build();
        CountDownLatch loaded = new CountDownLatch(1);
        pool.setOnLoadCompleteListener((p, id, status) -> loaded.countDown());
        int id = pool.load(file(400, 1).getPath(), 1);
        loaded.await();
        pool.play(id, 1, 1, 1, -1, 1);
        while (!hasEnded()) Thread.sleep(100);
        pool.release();
    }
}
