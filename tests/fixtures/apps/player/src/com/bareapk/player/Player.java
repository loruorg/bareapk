package com.bareapk.player;

import android.app.Activity;
import android.media.AudioAttributes;
import android.media.MediaDataSource;
import android.media.MediaMetadataRetriever;
import android.media.MediaPlayer;
import android.media.MediaRecorder;
import android.media.SoundPool;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.util.Arrays;

/** Plays files that it makes itself, one step after the other. */
public class Player extends Activity {
    private static final int RATE = 22050;
    private final Handler main = new Handler(Looper.getMainLooper());
    private File sound;
    private long started;
    /** The player of the last step, and the one for short sounds. Without this, a collection could take them away. */
    private MediaPlayer kept;
    private SoundPool pool;

    private static void log(String text) {
        Log.i("Player", text);
    }

    private String near(long expected) {
        long took = (System.nanoTime() - started) / 1_000_000;
        return took >= expected * 7 / 10 && took <= expected * 3 + 300 ? "ok" : took + " for " + expected;
    }

    private void step(Step step) {
        main.post(() -> {
            try {
                step.run();
            } catch (Exception e) {
                log("failed: " + e);
            }
        });
    }

    interface Step {
        void run() throws Exception;
    }

    /** A tone in a WAV file. */
    private byte[] tone(int ms) {
        int frames = RATE * ms / 1000;
        ByteBuffer b = ByteBuffer.allocate(44 + 2 * frames).order(ByteOrder.LITTLE_ENDIAN);
        b.put("RIFF".getBytes()).putInt(36 + 2 * frames).put("WAVEfmt ".getBytes()).putInt(16);
        b.putShort((short) 1).putShort((short) 1).putInt(RATE).putInt(2 * RATE).putShort((short) 2).putShort((short) 16);
        b.put("data".getBytes()).putInt(2 * frames);
        for (int i = 0; i < frames; i++) b.putShort((short) (8000 * Math.sin(2 * Math.PI * 440 * i / RATE)));
        return b.array();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        step(() -> {
            sound = new File(getFilesDir(), "tone.wav");
            try (FileOutputStream out = new FileOutputStream(sound)) {
                out.write(tone(400));
            }
            facts();
            wrong();
            whole();
        });
    }

    private void facts() throws IOException {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        r.setDataSource(sound.getPath());
        log("facts " + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_MIMETYPE) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_AUDIO) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_VIDEO) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_TITLE) + " " + r.getEmbeddedPicture() + " "
                + r.getFrameAtTime());
        r.release();
    }

    private void wrong() throws IOException {
        MediaPlayer p = new MediaPlayer();
        try {
            p.prepare();
        } catch (IllegalStateException e) {
            log("not ready");
        }
        File text = new File(getFilesDir(), "text.txt");
        Files.write(text.toPath(), "this is no sound at all, but a text".getBytes());
        p.reset();
        p.setDataSource(text.getPath());
        try {
            p.prepare();
        } catch (IOException e) {
            log(e.getMessage());
        }
        p.release();
        try {
            p.isPlaying();
        } catch (IllegalStateException e) {
            log("released");
        }
    }

    private void whole() throws IOException {
        MediaPlayer p = kept = new MediaPlayer();
        p.setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build());
        p.setDataSource(sound.getPath());
        p.setOnErrorListener((m, what, extra) -> {
            log("error " + what + " " + extra);
            return true;
        });
        p.setOnPreparedListener(m -> {
            log("prepared " + m.getDuration() + " at " + m.getCurrentPosition() + " size " + m.getVideoWidth() + " tracks "
                    + m.getTrackInfo().length + " type " + m.getTrackInfo()[0].getTrackType() + " chosen "
                    + m.getSelectedTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO));
            started = System.nanoTime();
            m.start();
            log("playing " + m.isPlaying());
        });
        p.setOnCompletionListener(m -> {
            log("completed in " + near(400) + " playing " + m.isPlaying() + " at " + Math.round(m.getCurrentPosition() / 50f) * 50);
            step(() -> jump(m));
        });
        p.prepareAsync();
    }

    private void jump(MediaPlayer p) {
        p.setOnSeekCompleteListener(m -> {
            log("moved to " + m.getCurrentPosition() + " playing " + m.isPlaying());
            started = System.nanoTime();
            m.start();
        });
        p.setOnCompletionListener(m -> {
            log("the rest in " + near(150));
            step(() -> repeat(m));
        });
        p.seekTo(250);
    }

    private void repeat(MediaPlayer p) throws Exception {
        p.setOnCompletionListener(m -> log("completed, but it repeats"));
        p.setLooping(true);
        p.setVolume(0.5f, 0.5f);
        p.start();
        Thread.sleep(1000);
        int at = p.getCurrentPosition();
        log("repeats " + p.isLooping() + " " + p.isPlaying() + " " + (at >= 0 && at <= 400 ? "ok" : "at " + at));
        p.pause();
        int still = p.getCurrentPosition();
        Thread.sleep(50);
        log("paused " + p.isPlaying() + " " + (p.getCurrentPosition() == still));
        p.setOnPreparedListener(null);
        p.stop();
        p.prepare();
        log("again at " + p.getCurrentPosition());
        p.setOnErrorListener((m, what, extra) -> {
            log("error " + what + " " + extra);
            m.release();
            step(this::follow);
            return true;
        });
        p.stop();
        p.start();
    }

    /** Two players without a gap, the second one from an object. */
    private void follow() throws IOException {
        // Long enough to play still when a busy computer brings the news of the first one late.
        byte[] data = tone(1000);
        // The listener of the first one holds the second one.
        MediaPlayer first = kept = new MediaPlayer(), second = new MediaPlayer();
        first.setDataSource(sound.getPath());
        first.prepare();
        second.setDataSource(new MediaDataSource() {
            @Override
            public int readAt(long position, byte[] buffer, int offset, int size) {
                if (position >= data.length) return -1;
                int count = (int) Math.min(size, data.length - position);
                System.arraycopy(data, (int) position, buffer, offset, count);
                return count;
            }

            @Override
            public long getSize() {
                return data.length;
            }

            @Override
            public void close() {}
        });
        second.prepare();
        log("object " + second.getDuration());
        first.setNextMediaPlayer(second);
        first.setOnCompletionListener(m -> log("first is over, second plays " + second.isPlaying()));
        second.setOnCompletionListener(m -> {
            log("second is over in " + near(1400));
            first.release();
            m.release();
            step(this::web);
        });
        started = System.nanoTime();
        first.start();
    }

    /** A file on a web server that gives any part of it. */
    private void web() throws IOException {
        byte[] tone = tone(3000);
        ServerSocket server = new ServerSocket(0, 5, InetAddress.getByName("127.0.0.1"));
        new Thread(() -> {
            while (true) {
                try (Socket s = server.accept()) {
                    BufferedReader in = new BufferedReader(new InputStreamReader(s.getInputStream()));
                    int from = 0;
                    String path = "";
                    for (String line = in.readLine(); line != null && !line.isEmpty(); line = in.readLine()) {
                        if (line.startsWith("GET ")) path = line.split(" ")[1];
                        if (line.toLowerCase().startsWith("range: bytes=")) from = Integer.parseInt(line.substring(13).split("-")[0]);
                    }
                    byte[] data = path.equals("/film/list.m3u8") ? LIST.getBytes() : path.equals("/film/part.aac") ? part : tone;
                    if (path.startsWith("/live")) {
                        // A stream without an end, which is as fast as its sound.
                        s.getOutputStream().write("HTTP/1.1 200 OK\r\nContent-Type: audio/x-wav\r\nConnection: close\r\n\r\n".getBytes());
                        s.getOutputStream().write(data, 0, 40);
                        s.getOutputStream().write(new byte[] {-1, -1, -1, -1});
                        for (int at = 44; ; at = at + 4410 < data.length ? at + 4410 : 44) {
                            s.getOutputStream().write(data, at, Math.min(4410, data.length - at));
                            Thread.sleep(90);
                        }
                    }
                    String head = (from == 0 ? "HTTP/1.1 200 OK" : "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes " + from + "-" + (data.length - 1) + "/" + data.length)
                            + "\r\nContent-Type: audio/x-wav\r\nAccept-Ranges: bytes\r\nConnection: close\r\nContent-Length: " + (data.length - from) + "\r\n\r\n";
                    s.getOutputStream().write(head.getBytes());
                    s.getOutputStream().write(data, from, data.length - from);
                } catch (IOException | InterruptedException e) {
                    // The player goes away in the middle of an answer. The end of the server is the end of the thread.
                    if (server.isClosed()) return;
                }
            }
        }).start();
        MediaPlayer p = kept = new MediaPlayer();
        int[] most = new int[1];
        p.setDataSource("http://127.0.0.1:" + server.getLocalPort() + "/tone.wav");
        p.setOnBufferingUpdateListener((m, percent) -> most[0] = Math.max(most[0], percent));
        p.setOnErrorListener((m, what, extra) -> {
            log("web error " + what + " " + extra);
            return true;
        });
        p.setOnPreparedListener(m -> {
            m.seekTo(2600);
            m.start();
            log("web " + m.getDuration() + " playing " + m.isPlaying());
        });
        p.setOnCompletionListener(m -> {
            log("web is over at " + m.getCurrentPosition() + " buffered " + most[0]);
            m.release();
            step(() -> live(server));
        });
        p.prepareAsync();
    }

    private void live(ServerSocket server) throws IOException {
        MediaPlayer p = kept = new MediaPlayer();
        p.setDataSource("http://127.0.0.1:" + server.getLocalPort() + "/live.wav");
        long asked = System.nanoTime();
        p.setOnErrorListener((m, what, extra) -> {
            log("live error " + what + " " + extra);
            return true;
        });
        p.setOnPreparedListener(m -> {
            m.start();
            // A second of sound was not sent yet when the first of it is heard.
            boolean early = System.nanoTime() - asked < 900_000_000L;
            main.postDelayed(() -> {
                log("live " + early + " plays " + (m.isPlaying() && m.getCurrentPosition() > 100));
                m.release();
                step(() -> list(server));
            }, 700);
        });
        p.prepareAsync();
    }

    private static final String LIST = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-PLAYLIST-TYPE:VOD\n"
            + "#EXTINF:0.5,\npart.aac\n#EXTINF:0.5,\npart.aac\n#EXTINF:0.5,\n../film/part.aac\n#EXT-X-ENDLIST\n";
    private volatile byte[] part;

    /** A list of files that play as one. */
    private void list(ServerSocket server) throws Exception {
        File file = new File(getFilesDir(), "part.aac");
        MediaRecorder r = new MediaRecorder(this);
        r.setAudioSource(MediaRecorder.AudioSource.MIC);
        r.setOutputFormat(MediaRecorder.OutputFormat.AAC_ADTS);
        r.setAudioEncoder(MediaRecorder.AudioEncoder.AAC);
        r.setAudioSamplingRate(44100);
        r.setOutputFile(file);
        r.prepare();
        r.start();
        Thread.sleep(500);
        r.stop();
        r.release();
        part = Files.readAllBytes(file.toPath());
        MediaPlayer p = kept = new MediaPlayer();
        p.setDataSource("http://127.0.0.1:" + server.getLocalPort() + "/film/list.m3u8");
        p.setOnErrorListener((m, what, extra) -> {
            log("list error " + what + " " + extra);
            return true;
        });
        p.setOnPreparedListener(m -> {
            log("list " + m.getDuration());
            started = System.nanoTime();
            m.start();
        });
        p.setOnCompletionListener(m -> {
            log("list is over in " + near(1500));
            m.release();
            try {
                server.close();
            } catch (IOException e) {
                log("server " + e);
            }
            step(this::pool);
        });
        p.prepareAsync();
    }

    private void pool() {
        pool = new SoundPool.Builder().setMaxStreams(2).build();
        int[] ids = new int[2];
        pool.setOnLoadCompleteListener((p, id, status) -> {
            log("loaded " + Arrays.binarySearch(ids, id) + " status " + (status == 0));
            if (id == ids[0]) return;
            int one = p.play(ids[0], 1, 1, 1, 0, 1);
            int two = p.play(ids[0], 1, 1, 2, -1, 1.5f);
            int three = p.play(ids[0], 1, 1, 1, 0, 1);
            int four = p.play(ids[0], 1, 1, 0, 0, 1);
            log("streams " + (one > 0) + (two > one) + (three > two) + " and none " + four);
            p.autoPause();
            p.autoResume();
            p.setVolume(two, 0.2f, 0.2f);
            p.stop(two);
            log("unload " + p.unload(ids[0]) + " " + p.unload(ids[0]) + " play " + p.play(ids[0], 1, 1, 1, 0, 1));
            p.release();
            log("done");
        });
        ids[0] = pool.load(sound.getPath(), 1);
        ids[1] = pool.load(new File(getFilesDir(), "text.txt").getPath(), 1);
    }
}
