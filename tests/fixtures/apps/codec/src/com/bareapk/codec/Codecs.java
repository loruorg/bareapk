package com.bareapk.codec;

import android.app.Activity;
import android.content.ContentValues;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ImageFormat;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.SurfaceTexture;
import android.media.Image;
import android.media.ImageReader;
import android.media.ImageWriter;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaDrm;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.media.MediaMetadataRetriever;
import android.media.MediaMuxer;
import android.media.MediaPlayer;
import android.media.MediaRecorder;
import android.media.MediaScannerConnection;
import android.media.UnsupportedSchemeException;
import android.net.Uri;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.ParcelFileDescriptor;
import android.provider.MediaStore;
import android.util.Log;
import android.util.Size;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;

import java.io.File;
import java.io.FileDescriptor;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;

/** Takes a file apart and decodes it in all ways that the platform has. The first half of it is red, the second one blue. */
public class Codecs extends Activity implements SurfaceHolder.Callback {
    private static void log(String text) {
        Log.i("Codecs", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        SurfaceView view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        setContentView(view);
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        new Thread(() -> {
            try {
                list();
                extract();
                old();
                pictures();
                callbacks(holder);
                facts();
                play(holder);
                save();
                read();
                texture();
                lost();
                film();
                written();
                drawn();
                recorded();
                library();
                protection();
                log("done");
            } catch (Throwable t) {
                log("failed: " + t);
                Log.e("CodecsError", "failed", t);
            }
        }).start();
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {}

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {}

    private AssetFileDescriptor file() throws IOException {
        return getAssets().openFd("colors.mp4");
    }

    private MediaExtractor open(String kind) throws IOException {
        MediaExtractor e = new MediaExtractor();
        try (AssetFileDescriptor f = file()) {
            e.setDataSource(f.getFileDescriptor(), f.getStartOffset(), f.getLength());
        }
        for (int i = 0; i < e.getTrackCount(); i++) {
            if (kind != null && e.getTrackFormat(i).getString(MediaFormat.KEY_MIME).startsWith(kind)) e.selectTrack(i);
        }
        return e;
    }

    private static MediaFormat chosen(MediaExtractor e) {
        return e.getTrackFormat(e.getSampleTrackIndex());
    }

    private void list() {
        MediaCodecList all = new MediaCodecList(MediaCodecList.ALL_CODECS);
        MediaFormat hd = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, 1920, 1080);
        log("decoder for HD " + all.findDecoderForFormat(hd));
        for (MediaCodecInfo info : all.getCodecInfos()) {
            if (!info.getName().equals("c2.android.avc.decoder")) continue;
            MediaCodecInfo.CodecCapabilities c = info.getCapabilitiesForType("video/avc");
            log("capabilities " + c.getVideoCapabilities().isSizeSupported(1920, 1080) + " "
                    + c.getVideoCapabilities().areSizeAndRateSupported(1920, 1080, 60) + " "
                    + c.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_AdaptivePlayback) + " levels "
                    + c.profileLevels.length + " encoder " + info.isEncoder() + " software " + info.isSoftwareOnly());
        }
        try {
            MediaCodec.createDecoderByType("video/nothing");
        } catch (Exception e) {
            log("none: " + e.getMessage());
        }
    }

    private void extract() throws IOException {
        MediaExtractor e = open(null);
        for (int i = 0; i < e.getTrackCount(); i++) {
            MediaFormat f = e.getTrackFormat(i);
            boolean video = f.containsKey(MediaFormat.KEY_WIDTH);
            log("track " + f.getString(MediaFormat.KEY_MIME) + " " + f.getLong(MediaFormat.KEY_DURATION) + " "
                    + (video ? f.getInteger(MediaFormat.KEY_WIDTH) + "x" + f.getInteger(MediaFormat.KEY_HEIGHT)
                            : f.getInteger(MediaFormat.KEY_SAMPLE_RATE) + "/" + f.getInteger(MediaFormat.KEY_CHANNEL_COUNT))
                    + " config " + f.getByteBuffer("csd-0").remaining());
            e.selectTrack(i);
        }
        int[] counts = new int[2];
        ByteBuffer buffer = ByteBuffer.allocate(100_000);
        long last = Long.MIN_VALUE;
        boolean inOrder = true;
        do {
            int size = e.readSampleData(buffer, 0);
            inOrder &= size == e.getSampleSize() && buffer.remaining() == size && (e.getSampleTrackIndex() == 0 || e.getSampleTime() >= last);
            if (e.getSampleTrackIndex() == 1) last = e.getSampleTime();
            counts[e.getSampleTrackIndex()]++;
        } while (e.advance());
        log("packets " + counts[0] + " and " + counts[1] + " " + inOrder + " end " + e.getSampleTime() + " "
                + e.readSampleData(buffer, 0));
        e.seekTo(700_000, MediaExtractor.SEEK_TO_PREVIOUS_SYNC);
        log("back at " + e.getSampleTime() / 10_000 + " key " + e.getSampleFlags());
        e.release();
    }

    /** The way of the first versions, with lists of buffers. */
    private void old() throws IOException {
        MediaExtractor e = open("audio/");
        MediaCodec c = MediaCodec.createDecoderByType(chosen(e).getString(MediaFormat.KEY_MIME));
        c.configure(chosen(e), null, null, 0);
        c.start();
        ByteBuffer[] in = c.getInputBuffers(), out = c.getOutputBuffers();
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        long frames = 0;
        double sum = 0;
        int crossings = 0, last = 0;
        boolean fed = false;
        String format = "";
        while ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) {
            int i = fed ? -1 : c.dequeueInputBuffer(1000);
            if (i >= 0) {
                int size = e.readSampleData(in[i], 0);
                fed = size < 0;
                c.queueInputBuffer(i, 0, Math.max(size, 0), fed ? 0 : e.getSampleTime(), fed ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                e.advance();
            }
            int o = c.dequeueOutputBuffer(info, 1000);
            if (o == MediaCodec.INFO_OUTPUT_BUFFERS_CHANGED) out = c.getOutputBuffers();
            if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                format = c.getOutputFormat().getInteger(MediaFormat.KEY_SAMPLE_RATE) + "/"
                        + c.getOutputFormat().getInteger(MediaFormat.KEY_CHANNEL_COUNT);
            }
            if (o < 0) continue;
            for (ByteBuffer b = out[o]; b.remaining() >= 2;) {
                int v = b.getShort();
                sum += v * v;
                if (last < 0 && v >= 0 && frames >= 4410 && frames < 39690) crossings++;
                last = v;
                frames++;
            }
            c.releaseOutputBuffer(o, false);
        }
        log("sound " + format + " " + (Math.abs(frames - 44100) < 2200) + " loud " + (Math.sqrt(sum / frames) > 1500) + " tone "
                + Math.round(crossings * 44100.0 / 35280 / 10) * 10);
        c.stop();
        c.release();
        try {
            c.start();
        } catch (IllegalStateException x) {
            log("released");
        }
        e.release();
    }

    private void pictures() throws IOException {
        MediaExtractor e = open("video/");
        MediaCodec c = MediaCodec.createByCodecName("OMX.google.h264.decoder");
        c.configure(chosen(e), null, null, 0);
        c.start();
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        List<String> seen = new ArrayList<>();
        boolean fed = false;
        while ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) {
            int i = fed ? -1 : c.dequeueInputBuffer(1000);
            if (i >= 0) {
                int size = e.readSampleData(c.getInputBuffer(i), 0);
                fed = size < 0;
                c.queueInputBuffer(i, 0, Math.max(size, 0), fed ? 0 : e.getSampleTime(), fed ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                e.advance();
            }
            int o = c.dequeueOutputBuffer(info, 1000);
            if (o < 0) continue;
            if (info.size > 0) {
                Image image = c.getOutputImage(o);
                Image.Plane[] p = image.getPlanes();
                int at = 10 * p[1].getRowStride() + 20 * p[1].getPixelStride();
                boolean red = (p[2].getBuffer().get(at) & 255) > 200, blue = (p[1].getBuffer().get(at) & 255) > 200;
                seen.add(info.presentationTimeUs / 1000 + (red ? "r" : blue ? "b" : "?") + (p[0].getBuffer().get(5 * p[0].getRowStride()) & 255)
                        + (image.getWidth() == 64 && image.getHeight() == 48 && c.getOutputBuffer(o).remaining() == 64 * 72 ? "" : "!"));
            }
            c.releaseOutputBuffer(o, false);
        }
        log("pictures " + seen);
        c.release();
        e.release();
    }

    private void callbacks(SurfaceHolder holder) throws Exception {
        MediaExtractor e = open("video/");
        HandlerThread thread = new HandlerThread("codec");
        thread.start();
        CountDownLatch end = new CountDownLatch(1), shown = new CountDownLatch(10);
        int[] outputs = new int[1];
        MediaCodec c = MediaCodec.createDecoderByType("video/avc");
        c.setCallback(new MediaCodec.Callback() {
            @Override
            public void onInputBufferAvailable(MediaCodec c, int i) {
                int size = e.readSampleData(c.getInputBuffer(i), 0);
                if (size < 0) {
                    c.queueInputBuffer(i, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                } else {
                    c.queueInputBuffer(i, 0, size, e.getSampleTime(), 0);
                    e.advance();
                }
            }

            @Override
            public void onOutputBufferAvailable(MediaCodec c, int i, MediaCodec.BufferInfo info) {
                boolean last = (info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                if (info.size > 0) outputs[0]++;
                c.releaseOutputBuffer(i, System.nanoTime() + 5_000_000);
                // The other thread stops the codec after this.
                if (last) end.countDown();
            }

            @Override
            public void onError(MediaCodec c, MediaCodec.CodecException x) {
                log("error " + x);
            }

            @Override
            public void onOutputFormatChanged(MediaCodec c, MediaFormat f) {
                log("format " + f.getInteger(MediaFormat.KEY_WIDTH) + "x" + f.getInteger(MediaFormat.KEY_HEIGHT));
            }
        }, new Handler(thread.getLooper()));
        c.setOnFrameRenderedListener((m, time, nanos) -> shown.countDown(), new Handler(thread.getLooper()));
        c.configure(chosen(e), holder.getSurface(), null, 0);
        c.start();
        log("called " + end.await(5, TimeUnit.SECONDS) + " " + outputs[0] + " shown " + shown.await(5, TimeUnit.SECONDS));
        c.stop();
        c.release();
        thread.quit();
        e.release();
    }

    private static String color(Bitmap b) {
        int c = b.getPixel(b.getWidth() / 2, b.getHeight() / 2);
        return b.getWidth() + "x" + b.getHeight() + " " + (Color.red(c) > 240 ? "red" : Color.blue(c) > 240 ? "blue" : Integer.toHexString(c));
    }

    private void facts() throws IOException {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try (AssetFileDescriptor f = file()) {
            r.setDataSource(f.getFileDescriptor(), f.getStartOffset(), f.getLength());
        }
        log("facts " + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_TITLE) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH) + " "
                + r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_VIDEO));
        log("frames " + color(r.getFrameAtTime(0)) + ", " + color(r.getFrameAtTime(900_000, MediaMetadataRetriever.OPTION_CLOSEST)) + ", "
                + color(r.getScaledFrameAtTime(800_000, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, 32, 32)));
        r.release();
    }

    private void play(SurfaceHolder holder) throws Exception {
        CountDownLatch end = new CountDownLatch(1), first = new CountDownLatch(1);
        MediaPlayer p = new MediaPlayer();
        try (AssetFileDescriptor f = file()) {
            p.setDataSource(f);
        }
        p.setDisplay(holder);
        p.setOnVideoSizeChangedListener((m, w, h) -> log("size " + w + "x" + h));
        p.setOnInfoListener((m, what, extra) -> {
            if (what == MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START) first.countDown();
            return false;
        });
        p.setOnCompletionListener(m -> end.countDown());
        p.prepare();
        long start = System.nanoTime();
        p.start();
        boolean done = end.await(9, TimeUnit.SECONDS);
        long took = (System.nanoTime() - start) / 1_000_000;
        log("played " + done + " " + (took > 800 && took < 4000 ? "ok" : "in " + took) + " first " + (first.getCount() == 0));
        p.release();
    }

    /** Half a second of a tone, through the encoder into a file. */
    // The pictures of a video and of a canvas, as an app gets them from a surface.
    private void read() throws Exception {
        HandlerThread thread = new HandlerThread("images");
        thread.start();
        CountDownLatch seen = new CountDownLatch(10);
        ImageReader r = ImageReader.newInstance(64, 48, ImageFormat.YUV_420_888, 2);
        ArrayList<String> all = new ArrayList<>();
        r.setOnImageAvailableListener(reader -> {
            try (Image i = reader.acquireNextImage()) {
                Image.Plane[] p = i.getPlanes();
                boolean red = (p[2].getBuffer().get(10 * p[2].getRowStride() + 20) & 255) > 200;
                all.add(i.getTimestamp() / 1_000_000 + (red ? "r" : "b") + (i.getWidth() == 64 && i.getHeight() == 48 ? p.length : 0));
            }
            seen.countDown();
        }, new Handler(thread.getLooper()));
        MediaExtractor e = open("video/");
        MediaCodec c = MediaCodec.createDecoderByType("video/avc");
        c.configure(chosen(e), r.getSurface(), null, 0);
        c.start();
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        long shown = 10;
        while ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) {
            int i = c.dequeueInputBuffer(1000);
            if (i >= 0) {
                int size = e.readSampleData(c.getInputBuffer(i), 0);
                c.queueInputBuffer(i, 0, Math.max(size, 0), e.getSampleTime(), size < 0 ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
                e.advance();
            }
            int o = c.dequeueOutputBuffer(info, 1000);
            if (o < 0) {
                info.flags = 0;
                continue;
            }
            c.releaseOutputBuffer(o, info.size > 0);
            // The reader has room for two.
            while (info.size > 0 && seen.getCount() == shown) Thread.sleep(1);
            shown = seen.getCount();
        }
        log("read " + seen.await(5, TimeUnit.SECONDS) + " " + all);
        c.release();
        e.release();
        r.close();

        ImageReader pixels = ImageReader.newInstance(20, 10, PixelFormat.RGBA_8888, 1);
        log("nothing " + pixels.acquireLatestImage());
        Canvas canvas = pixels.getSurface().lockCanvas(null);
        canvas.drawColor(Color.rgb(10, 200, 30));
        pixels.getSurface().unlockCanvasAndPost(canvas);
        Image i = pixels.acquireLatestImage();
        Image.Plane p = i.getPlanes()[0];
        ByteBuffer b = p.getBuffer();
        int at = 3 * p.getRowStride() + 4 * p.getPixelStride();
        log("canvas " + i.getWidth() + "x" + i.getHeight() + " " + b.get(at) + " " + (b.get(at + 1) & 255) + " " + b.get(at + 2) + " "
                + i.getHardwareBuffer().getWidth() + " " + (i.getTimestamp() > 0));
        try {
            pixels.acquireNextImage();
        } catch (IllegalStateException x) {
            log("one at a time");
        }
        i.close();
        pixels.close();
        thread.quit();
    }

    // A texture hears of pictures that no thread of the app shows. And whoever takes pictures gets each at once with its time,
    // also one for next year.
    private void texture() throws Exception {
        HandlerThread thread = new HandlerThread("textures");
        thread.start();
        Handler handler = new Handler(thread.getLooper());
        CountDownLatch there = new CountDownLatch(1), both = new CountDownLatch(2);
        SurfaceTexture texture = new SurfaceTexture(false);
        texture.setOnFrameAvailableListener(t -> there.countDown(), handler);
        Surface surface = new Surface(texture);
        MediaPlayer p = new MediaPlayer();
        try (AssetFileDescriptor f = file()) {
            p.setDataSource(f);
        }
        p.setSurface(surface);
        p.prepare();
        p.start();
        boolean heard = there.await(5, TimeUnit.SECONDS);
        p.release();
        surface.release();
        texture.release();
        ImageReader r = ImageReader.newInstance(64, 48, ImageFormat.YUV_420_888, 3);
        r.setOnImageAvailableListener(reader -> both.countDown(), handler);
        MediaExtractor e = open("video/");
        MediaCodec c = MediaCodec.createDecoderByType("video/avc");
        c.configure(chosen(e), r.getSurface(), null, 0);
        c.start();
        long year = System.nanoTime() + TimeUnit.DAYS.toNanos(365);
        c.releaseOutputBuffer(next(e, c), year);
        c.releaseOutputBuffer(next(e, c), true);
        both.await(5, TimeUnit.SECONDS);
        try (Image first = r.acquireNextImage(); Image second = r.acquireNextImage()) {
            log("texture " + heard + " " + (first.getTimestamp() == year) + " " + second.getTimestamp() / 1_000_000);
        }
        c.release();
        e.release();
        r.close();
        thread.quit();
    }

    // An app that keeps only the descriptor of a file and loses its owner. The garbage of its next steps must not close the file.
    private void lost() throws Exception {
        File file = new File(getCacheDir(), "lost.mp4");
        FileDescriptor descriptor = ParcelFileDescriptor
                .open(file, ParcelFileDescriptor.MODE_CREATE | ParcelFileDescriptor.MODE_READ_WRITE)
                .getFileDescriptor();
        long sum = 0;
        for (int i = 0; i < 100; i++) sum += new byte[100_000].length;
        MediaMuxer muxer = new MediaMuxer(descriptor, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
        muxer.release();
        log("lost owner " + sum + " " + (file.length() > 0));
    }

    // The next picture of a film.
    private static int next(MediaExtractor e, MediaCodec c) {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        int o;
        while ((o = c.dequeueOutputBuffer(info, 1000)) < 0) {
            int i = c.dequeueInputBuffer(1000);
            if (i < 0) continue;
            int size = e.readSampleData(c.getInputBuffer(i), 0);
            c.queueInputBuffer(i, 0, Math.max(size, 0), Math.max(e.getSampleTime(), 0), size < 0 ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
            e.advance();
        }
        return o;
    }

    private static ByteBuffer part(Image i, int n) {
        return i.getPlanes()[n].getBuffer();
    }

    // The library of the phone knows what a film says about itself, and has a picture of it.
    private void library() throws Exception {
        ContentValues v = new ContentValues();
        v.put(MediaStore.MediaColumns.DISPLAY_NAME, "library.mp4");
        v.put(MediaStore.MediaColumns.MIME_TYPE, "video/mp4");
        v.put(MediaStore.MediaColumns.IS_PENDING, 1);
        Uri uri = getContentResolver().insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, v);
        try (InputStream in = getAssets().open("colors.mp4"); OutputStream out = getContentResolver().openOutputStream(uri)) {
            byte[] part = new byte[8192];
            for (int n; (n = in.read(part)) > 0;) out.write(part, 0, n);
        }
        v.clear();
        v.put(MediaStore.MediaColumns.IS_PENDING, 0);
        getContentResolver().update(uri, v, null, null);
        String[] columns = {MediaStore.Video.Media.TITLE, MediaStore.Video.Media.DURATION, MediaStore.Video.Media.WIDTH, MediaStore.Video.Media.ALBUM};
        try (Cursor c = getContentResolver().query(uri, columns, null, null, null)) {
            c.moveToFirst();
            log("library " + c.getString(0) + " " + c.getLong(1) + " " + c.getInt(2) + " " + c.getString(3));
        }
        log("thumbnail " + color(getContentResolver().loadThumbnail(uri, new Size(32, 32), null)));
        getContentResolver().delete(uri, null, null);

        // Files that come without a word, and several threads that ask for them at once.
        File music = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_MUSIC);
        music.mkdirs();
        ArrayList<File> files = new ArrayList<>();
        for (int n = 0; n < 6; n++) {
            File f = new File(music, "own" + n + ".mp4");
            files.add(f);
            Files.copy(getAssets().open("colors.mp4"), f.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
        MediaScannerConnection.scanFile(this, new String[] {files.get(0).getPath()}, null, null);
        Thread.sleep(1600);
        ExecutorService threads = Executors.newFixedThreadPool(4);
        ArrayList<Future<Integer>> counts = new ArrayList<>();
        for (int n = 0; n < 4; n++) {
            counts.add(threads.submit(() -> {
                try (Cursor c = getContentResolver().query(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, columns, "title = 'Two colors'", null, null)) {
                    return c.getCount();
                }
            }));
        }
        StringBuilder all = new StringBuilder();
        for (Future<Integer> f : counts) all.append(' ').append(f.get() > 0);
        log("asked at once" + all);
        threads.shutdown();
        for (File f : files) f.delete();
    }

    // A film of what the app draws, as a recorder of the screen makes it.
    private void recorded() throws Exception {
        File file = new File(getCacheDir(), "recorded.mp4");
        MediaRecorder r = new MediaRecorder(this);
        r.setVideoSource(MediaRecorder.VideoSource.SURFACE);
        r.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4);
        r.setVideoEncoder(MediaRecorder.VideoEncoder.H264);
        r.setVideoSize(80, 48);
        r.setVideoFrameRate(20);
        r.setVideoEncodingBitRate(300_000);
        r.setOrientationHint(90);
        r.setOutputFile(file.getPath());
        try {
            r.getSurface();
        } catch (IllegalStateException e) {
            log("no surface yet");
        }
        r.prepare();
        Surface surface = r.getSurface();
        r.start();
        for (int n = 0; n < 5; n++) {
            Canvas canvas = surface.lockCanvas(null);
            canvas.drawColor(Color.rgb(200, 0, 0));
            surface.unlockCanvasAndPost(canvas);
            Thread.sleep(60);
        }
        r.stop();
        r.release();
        MediaExtractor e = new MediaExtractor();
        e.setDataSource(file.getPath());
        e.selectTrack(0);
        int pictures = 0;
        for (; e.getSampleTime() >= 0; e.advance()) pictures++;
        MediaFormat f = e.getTrackFormat(0);
        long millis = f.getLong(MediaFormat.KEY_DURATION) / 1000;
        log("recorded " + e.getTrackCount() + " track " + f.getInteger(MediaFormat.KEY_WIDTH) + "x" + f.getInteger(MediaFormat.KEY_HEIGHT)
                + " turned " + f.getInteger(MediaFormat.KEY_ROTATION) + " pictures " + pictures + " "
                + (millis > 200 && millis < 3000 ? "ok" : millis));
        e.release();
    }

    // Pictures that the app writes itself, and those of one surface that go on to the next.
    private void written() throws Exception {
        HandlerThread thread = new HandlerThread("writer");
        thread.start();
        ImageReader pixels = ImageReader.newInstance(20, 10, PixelFormat.RGBA_8888, 2);
        ImageWriter w = ImageWriter.newInstance(pixels.getSurface(), 2);
        CountDownLatch released = new CountDownLatch(1);
        w.setOnImageReleasedListener(x -> released.countDown(), new Handler(thread.getLooper()));
        Image i = w.dequeueInputImage();
        part(i, 0).put(new byte[] {1, 2, 3, 4});
        i.setTimestamp(123_456_789);
        w.queueInputImage(i);
        Image read = pixels.acquireNextImage();
        byte[] four = new byte[4];
        part(read, 0).get(four);
        log("written " + w.getFormat() + " " + read.getWidth() + "x" + read.getHeight() + " " + Arrays.toString(four) + " "
                + read.getTimestamp() + " " + released.await(5, TimeUnit.SECONDS));
        w.dequeueInputImage();
        w.dequeueInputImage().close();
        w.dequeueInputImage();
        try {
            w.dequeueInputImage();
        } catch (IllegalStateException e) {
            log("two at a time");
        }
        w.close();
        read.close();
        pixels.close();

        ImageReader first = ImageReader.newInstance(8, 4, ImageFormat.YUV_420_888, 1);
        ImageReader last = ImageReader.newInstance(8, 4, ImageFormat.YUV_420_888, 1);
        w = ImageWriter.newInstance(first.getSurface(), 1, ImageFormat.YUV_420_888);
        ImageWriter next = ImageWriter.newInstance(last.getSurface(), 1);
        for (int n = 1; n <= 2; n++) {
            i = w.dequeueInputImage();
            for (int p = 0; p < 3; p++) part(i, p).put(0, (byte) (10 * n + p));
            i.setTimestamp(n * 1001);
            w.queueInputImage(i);
            read = first.acquireNextImage();
            part(read, 1).put(0, (byte) 77);
            next.queueInputImage(read);
            read = last.acquireNextImage();
            log("sent on " + part(read, 0).get(0) + " " + part(read, 1).get(0) + " " + part(read, 2).get(0) + " at " + read.getTimestamp());
            read.close();
        }
        for (AutoCloseable c : new AutoCloseable[] {w, next, first, last}) c.close();
        thread.quit();
    }

    // Encodes what is drawn on the surface of the encoder: three green pictures.
    private void drawn() throws Exception {
        File file = new File(getCacheDir(), "drawn.mp4");
        MediaFormat f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, 80, 48);
        f.setInteger(MediaFormat.KEY_BIT_RATE, 300_000);
        f.setInteger(MediaFormat.KEY_FRAME_RATE, 20);
        f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1);
        f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        MediaCodec c = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
        c.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        Surface surface = c.createInputSurface();
        c.start();
        MediaMuxer muxer = new MediaMuxer(file.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        int track = -1, packets = 0;
        long last = -1;
        boolean rising = true;
        for (int n = 0; n < 4; n++) {
            if (n < 3) {
                Canvas canvas = surface.lockHardwareCanvas();
                canvas.drawColor(Color.rgb(0, 200, 0));
                surface.unlockCanvasAndPost(canvas);
                Thread.sleep(30);
            } else {
                c.signalEndOfInputStream();
            }
            while (true) {
                int o = c.dequeueOutputBuffer(info, n < 3 ? 100 : 5_000_000);
                if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    track = muxer.addTrack(c.getOutputFormat());
                    muxer.start();
                    continue;
                }
                if (o < 0) break;
                if (info.size > 0 && (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) {
                    muxer.writeSampleData(track, c.getOutputBuffer(o), info);
                    packets++;
                    rising &= info.presentationTimeUs > last;
                    last = info.presentationTimeUs;
                }
                c.releaseOutputBuffer(o, false);
                if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) break;
            }
        }
        c.release();
        surface.release();
        muxer.stop();
        muxer.release();
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        r.setDataSource(file.getPath());
        Bitmap b = r.getFrameAtTime(0);
        int color = b.getPixel(40, 24);
        log("drawn " + packets + " packets " + rising + " " + b.getWidth() + "x" + b.getHeight() + " green "
                + (Color.red(color) < 12 && Math.abs(Color.green(color) - 200) < 12 && Color.blue(color) < 12));
        r.release();
    }

    private void protection() {
        // The scheme that every browser has.
        UUID clear = new UUID(0xe2719d58a985b3c9L, 0x781ab030af78d30eL);
        try {
            new MediaDrm(clear);
            log("protection " + MediaDrm.isCryptoSchemeSupported(clear));
        } catch (UnsupportedSchemeException e) {
            log("no protection " + MediaDrm.isCryptoSchemeSupported(clear));
        }
    }

    // Encodes ten pictures, writes them into a file, and looks at them again. The first five are red, the others blue.
    private void film() throws IOException {
        File file = new File(getCacheDir(), "film.mp4");
        MediaFormat f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, 64, 48);
        f.setInteger(MediaFormat.KEY_BIT_RATE, 300_000);
        f.setInteger(MediaFormat.KEY_FRAME_RATE, 10);
        f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1);
        f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible);
        String name = new MediaCodecList(MediaCodecList.REGULAR_CODECS).findEncoderForFormat(f);
        MediaCodec c = MediaCodec.createByCodecName(name);
        c.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        c.start();
        MediaMuxer muxer = new MediaMuxer(file.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        int given = 0, packets = 0, keys = 0, track = -1;
        boolean headers = false;
        while ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) {
            int i = given > 10 ? -1 : c.dequeueInputBuffer(1000);
            if (i >= 0) {
                if (given < 10) {
                    Image image = c.getInputImage(i);
                    int[] color = given < 5 ? new int[] {81, 90, 240} : new int[] {41, 240, 110};
                    for (int n = 0; n < 3; n++) {
                        Image.Plane p = image.getPlanes()[n];
                        for (int y = 0; y < (n == 0 ? 48 : 24); y++) {
                            for (int x = 0; x < (n == 0 ? 64 : 32); x++) {
                                p.getBuffer().put(y * p.getRowStride() + x * p.getPixelStride(), (byte) color[n]);
                            }
                        }
                    }
                }
                c.queueInputBuffer(i, 0, given < 10 ? 64 * 48 * 3 / 2 : 0, given * 100_000L, given < 10 ? 0 : MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                given++;
            }
            int o = c.dequeueOutputBuffer(info, 1000);
            if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                headers = c.getOutputFormat().getByteBuffer("csd-0").get(4) == 0x67 && c.getOutputFormat().getByteBuffer("csd-1").get(4) == 0x68;
                track = muxer.addTrack(c.getOutputFormat());
                muxer.start();
            }
            if (o < 0) {
                info.flags = 0;
                continue;
            }
            if (info.size > 0 && (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0) {
                muxer.writeSampleData(track, c.getOutputBuffer(o), info);
                packets++;
                if ((info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) keys++;
            }
            c.releaseOutputBuffer(o, false);
        }
        c.release();
        muxer.stop();
        muxer.release();
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        r.setDataSource(file.getPath());
        log("film " + headers + " " + packets + " packets " + keys + " key " + color(r.getFrameAtTime(0)) + ", "
                + color(r.getFrameAtTime(900_000, MediaMetadataRetriever.OPTION_CLOSEST)));
        r.release();
    }

    private void save() throws IOException {
        File file = new File(getCacheDir(), "tone.m4a");
        MediaFormat f = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, 44100, 2);
        f.setInteger(MediaFormat.KEY_BIT_RATE, 96000);
        f.setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC);
        MediaCodec c = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC);
        c.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        c.start();
        MediaMuxer muxer = new MediaMuxer(file.getPath(), MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        int written = 0, packets = 0, track = -1, all = 22050;
        boolean config = false, fed = false;
        while ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) == 0) {
            int i = fed ? -1 : c.dequeueInputBuffer(1000);
            if (i >= 0) {
                ByteBuffer b = c.getInputBuffer(i);
                int start = written;
                for (int n = Math.min(all - written, 2000); n > 0; n--, written++) {
                    short v = (short) (9000 * Math.sin(2 * Math.PI * 500 * written / 44100));
                    b.putShort(v).putShort(v);
                }
                fed = written == all;
                c.queueInputBuffer(i, 0, b.position(), start * 1_000_000L / 44100, fed ? MediaCodec.BUFFER_FLAG_END_OF_STREAM : 0);
            }
            int o = c.dequeueOutputBuffer(info, 1000);
            if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                track = muxer.addTrack(c.getOutputFormat());
                muxer.start();
            }
            if (o < 0) continue;
            if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                config = info.size == 2;
            } else if (info.size > 0) {
                muxer.writeSampleData(track, c.getOutputBuffer(o), info);
                packets++;
            }
            c.releaseOutputBuffer(o, false);
        }
        c.release();
        muxer.stop();
        muxer.release();
        MediaExtractor e = new MediaExtractor();
        e.setDataSource(file.getPath());
        MediaFormat back = e.getTrackFormat(0);
        e.selectTrack(0);
        int count = 1;
        while (e.advance()) count++;
        log("saved " + config + " " + (packets >= 22 && packets <= 24) + " " + (count == packets) + " " + back.getString(MediaFormat.KEY_MIME) + " "
                + back.getInteger(MediaFormat.KEY_SAMPLE_RATE) + "/" + back.getInteger(MediaFormat.KEY_CHANNEL_COUNT) + " "
                + Math.round(back.getLong(MediaFormat.KEY_DURATION) / 50_000f) * 50 + " ms " + (file.length() < 9000));
        e.release();
    }
}
