package com.bareapk.sound;

import android.app.Activity;
import android.graphics.Canvas;
import android.graphics.Color;
import android.media.AudioAttributes;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioRecord;
import android.media.AudioTimestamp;
import android.media.AudioTrack;
import android.media.MediaMetadataRetriever;
import android.media.MediaPlayer;
import android.media.MediaRecorder;
import android.media.PlaybackParams;
import android.media.VolumeShaper;
import android.media.audiofx.BassBoost;
import android.media.audiofx.EnvironmentalReverb;
import android.media.audiofx.DynamicsProcessing;
import android.media.audiofx.Equalizer;
import android.media.audiofx.LoudnessEnhancer;
import android.media.audiofx.PresetReverb;
import android.media.audiofx.Virtualizer;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Surface;
import java.io.File;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Plays and records without a loudspeaker, and looks at times and positions. */
public class Sound extends Activity {
    private static final int RATE = 44100;

    private static void log(String text) {
        Log.i("Sound", text);
    }

    /** True when a time in milliseconds is near the expected one. A busy computer may take longer. */
    private static String near(long took, long expected) {
        return took >= expected * 7 / 10 && took <= expected * 3 + 200 ? "ok" : took + " for " + expected;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(() -> {
            try {
                devices();
                stream();
                clip();
                fast();
                shapes();
                record();
                effects();
                file();
                log("done");
            } catch (Throwable t) {
                log("failed: " + t);
                Log.e("SoundError", "failed", t);
            }
        }).start();
    }

    private void effects() {
        MediaPlayer player = new MediaPlayer();
        Equalizer e = new Equalizer(0, player.getAudioSessionId());
        short[] range = e.getBandLevelRange();
        log("equalizer " + e.getNumberOfBands() + " bands " + range[0] + " to " + range[1] + " at " + e.getCenterFreq((short) 2) / 1000
                + " presets " + e.getNumberOfPresets() + " " + e.getPresetName((short) 9));
        e.usePreset((short) 5);
        log("level " + e.getBandLevel((short) 2) + " enabled " + e.getEnabled() + " " + e.setEnabled(true) + " " + e.getEnabled());
        e.setBandLevel((short) 0, (short) -1000);
        log("settings " + e.getProperties());
        LoudnessEnhancer l = new LoudnessEnhancer(player.getAudioSessionId());
        l.setTargetGain(700);
        log("gain " + l.getTargetGain());
        BassBoost b = new BassBoost(0, player.getAudioSessionId());
        b.setStrength((short) 500);
        log("bass " + b.getStrengthSupported() + " " + b.getRoundedStrength());
        Virtualizer v = new Virtualizer(0, player.getAudioSessionId());
        v.setStrength((short) 800);
        log("virtualizer " + v.getStrengthSupported() + " " + v.getRoundedStrength());
        PresetReverb r = new PresetReverb(0, 0);
        r.setPreset(PresetReverb.PRESET_LARGEHALL);
        log("hall " + r.getPreset() + " " + r.setEnabled(true) + " " + r.getDescriptor().connectMode);
        player.attachAuxEffect(r.getId());
        player.setAuxEffectSendLevel(0.5f);
        EnvironmentalReverb room = new EnvironmentalReverb(0, player.getAudioSessionId());
        room.setDecayTime(2000);
        room.setReverbLevel((short) -300);
        log("room " + room.getDecayTime() + " " + room.getReverbLevel() + " " + room.getDescriptor().connectMode);
        v.release();
        r.release();
        room.release();
        try {
            e.setBandLevel((short) 9, (short) 0);
        } catch (IllegalArgumentException x) {
            log("no such band");
        }
        DynamicsProcessing.Config.Builder c = new DynamicsProcessing.Config.Builder(
                DynamicsProcessing.VARIANT_FAVOR_FREQUENCY_RESOLUTION, 2, true, 2, true, 2, false, 0, true);
        DynamicsProcessing d = new DynamicsProcessing(0, player.getAudioSessionId(), c.build());
        d.setPreEqBandAllChannelsTo(1, new DynamicsProcessing.EqBand(true, 20000, 4.5f));
        d.setInputGainbyChannel(1, -3);
        d.setEnabled(true);
        log("dynamics " + d.getChannelCount() + " " + d.getPreEqBandByChannelIndex(0, 1).getGain() + " " + d.getInputGainByChannelIndex(1)
                + " " + d.getMbcByChannelIndex(0).getBandCount() + " " + d.getLimiterByChannelIndex(1).isInUse() + " " + d.getEnabled());
        d.release();
        e.release();
        l.release();
        b.release();
        player.release();
    }

    /** Records into files, and looks at them. */
    private void file() throws Exception {
        int[][] kinds = {{MediaRecorder.OutputFormat.MPEG_4, MediaRecorder.AudioEncoder.AAC},
            {MediaRecorder.OutputFormat.THREE_GPP, MediaRecorder.AudioEncoder.AMR_NB},
            {MediaRecorder.OutputFormat.AAC_ADTS, MediaRecorder.AudioEncoder.AAC},
            {MediaRecorder.OutputFormat.OGG, MediaRecorder.AudioEncoder.OPUS}};
        for (int[] kind : kinds) {
            File f = new File(getCacheDir(), "record");
            MediaRecorder r = new MediaRecorder(this);
            r.setAudioSource(MediaRecorder.AudioSource.MIC);
            r.setOutputFormat(kind[0]);
            r.setAudioEncoder(kind[1]);
            r.setAudioSamplingRate(kind[1] == MediaRecorder.AudioEncoder.AAC ? 44100 : kind[1] == MediaRecorder.AudioEncoder.OPUS ? 48000 : 8000);
            r.setOutputFile(f.getPath());
            CountDownLatch end = new CountDownLatch(1);
            if (kind[0] == MediaRecorder.OutputFormat.AAC_ADTS) {
                r.setMaxDuration(300);
                r.setOnInfoListener((m, what, extra) -> {
                    if (what == MediaRecorder.MEDIA_RECORDER_INFO_MAX_DURATION_REACHED) end.countDown();
                });
            }
            r.prepare();
            r.start();
            String how = kind[0] == MediaRecorder.OutputFormat.AAC_ADTS ? "limit " + end.await(5, TimeUnit.SECONDS) : "time";
            if (end.getCount() > 0) Thread.sleep(400);
            r.stop();
            r.release();
            MediaMetadataRetriever m = new MediaMetadataRetriever();
            m.setDataSource(f.getPath());
            long millis = Long.parseLong(m.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION));
            log("recorded " + m.extractMetadata(MediaMetadataRetriever.METADATA_KEY_MIMETYPE) + " " + how + " "
                    + (millis > 200 && millis < 3000 ? "ok" : millis));
            m.release();
        }
        film();
        try {
            new MediaRecorder(this).start();
        } catch (IllegalStateException e) {
            log("not prepared");
        }
    }

    /** Sound and pictures in one file, with a pause. */
    private void film() throws Exception {
        File f = new File(getCacheDir(), "film.mp4");
        MediaRecorder r = new MediaRecorder(this);
        r.setAudioSource(MediaRecorder.AudioSource.MIC);
        r.setVideoSource(MediaRecorder.VideoSource.SURFACE);
        r.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4);
        r.setAudioEncoder(MediaRecorder.AudioEncoder.AAC);
        r.setVideoEncoder(MediaRecorder.VideoEncoder.H264);
        r.setVideoSize(64, 48);
        r.setOutputFile(f.getPath());
        r.prepare();
        Surface surface = r.getSurface();
        r.start();
        for (int n = 0; n < 6; n++) {
            Canvas canvas = surface.lockCanvas(null);
            canvas.drawColor(Color.BLUE);
            surface.unlockCanvasAndPost(canvas);
            Thread.sleep(60);
            if (n == 2) {
                r.pause();
                Thread.sleep(400);
                r.resume();
            }
        }
        r.stop();
        r.release();
        MediaMetadataRetriever m = new MediaMetadataRetriever();
        m.setDataSource(f.getPath());
        long millis = Long.parseLong(m.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION));
        log("film " + m.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_AUDIO) + " "
                + m.extractMetadata(MediaMetadataRetriever.METADATA_KEY_HAS_VIDEO) + " " + (millis > 200 && millis < 3000 ? "ok" : millis));
        m.release();
    }

    private void devices() {
        AudioManager manager = getSystemService(AudioManager.class);
        for (AudioDeviceInfo d : manager.getDevices(AudioManager.GET_DEVICES_ALL)) {
            log("device " + d.getType() + (d.isSink() ? " out " : " in ") + d.getSampleRates().length);
        }
        log("rate " + manager.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE) + " frames "
                + manager.getProperty(AudioManager.PROPERTY_OUTPUT_FRAMES_PER_BUFFER) + " music "
                + manager.isMusicActive() + " native " + AudioTrack.getNativeOutputSampleRate(AudioManager.STREAM_MUSIC));
        AudioAttributes music = new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build();
        for (AudioDeviceInfo d : manager.getAudioDevicesForAttributes(music)) log("music goes to " + d.getType());
        manager.setMicrophoneMute(true);
        boolean muted = manager.isMicrophoneMute();
        manager.setMicrophoneMute(false);
        log("muted " + muted + " " + manager.isMicrophoneMute());
        log("smallest " + AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT)
                + " bad " + AudioTrack.getMinBufferSize(1, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT));
    }

    private AudioTrack.Builder builder(int encoding, int mask, int bytes) {
        return new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build())
                .setAudioFormat(new AudioFormat.Builder().setSampleRate(RATE).setEncoding(encoding).setChannelMask(mask).build())
                .setBufferSizeInBytes(bytes);
    }

    private void stream() throws Exception {
        int bytes = 4 * RATE / 10;
        AudioTrack track = builder(AudioFormat.ENCODING_PCM_16BIT, AudioFormat.CHANNEL_OUT_STEREO, bytes).build();
        log("state " + track.getState() + " play " + track.getPlayState() + " frames " + track.getBufferSizeInFrames()
                + " session " + (track.getAudioSessionId() > 0) + " stream " + track.getStreamType());
        CountDownLatch marker = new CountDownLatch(1), periods = new CountDownLatch(3);
        track.setNotificationMarkerPosition(RATE / 5);
        track.setPositionNotificationPeriod(RATE / 10);
        track.setPlaybackPositionUpdateListener(new AudioTrack.OnPlaybackPositionUpdateListener() {
            @Override
            public void onMarkerReached(AudioTrack t) {
                marker.countDown();
            }

            @Override
            public void onPeriodicNotification(AudioTrack t) {
                periods.countDown();
            }
        }, new Handler(Looper.getMainLooper()));
        short[] sound = new short[2 * RATE / 2];
        log("early " + track.write(sound, 0, 100, AudioTrack.WRITE_NON_BLOCKING) + " head " + track.getPlaybackHeadPosition());
        long start = System.nanoTime();
        track.play();
        int written = track.write(sound, 0, sound.length);
        log("wrote " + written + " in " + near((System.nanoTime() - start) / 1_000_000, 400) + " music "
                + getSystemService(AudioManager.class).isMusicActive());
        log("marker " + marker.await(2, TimeUnit.SECONDS) + " periods " + periods.await(2, TimeUnit.SECONDS));
        AudioTimestamp stamp = new AudioTimestamp();
        boolean known = track.getTimestamp(stamp);
        log("stamp " + known + " " + (stamp.framePosition > RATE / 4 && Math.abs(stamp.nanoTime - System.nanoTime()) < 500_000_000L));
        track.pause();
        int head = track.getPlaybackHeadPosition();
        Thread.sleep(60);
        log("paused " + (head > RATE / 4 && head <= RATE / 2 + 50) + " same " + (head == track.getPlaybackHeadPosition()));
        track.flush();
        log("flushed " + track.getPlaybackHeadPosition());
        track.play();
        track.write(sound, 0, 2 * RATE / 20);
        track.stop();
        log("stopped " + track.getPlayState() + " " + track.getPlaybackHeadPosition() + " underruns " + (track.getUnderrunCount() < 3));
        track.release();
        try {
            track.play();
        } catch (IllegalStateException e) {
            log("released " + track.getState());
        }
    }

    private void clip() throws Exception {
        float[] sound = new float[RATE / 10];
        AudioTrack track = builder(AudioFormat.ENCODING_PCM_FLOAT, AudioFormat.CHANNEL_OUT_MONO, 4 * sound.length)
                .setTransferMode(AudioTrack.MODE_STATIC).build();
        log("clip " + track.getState() + " wrote " + track.write(sound, 0, sound.length, AudioTrack.WRITE_BLOCKING) + " "
                + track.getState());
        log("loop " + track.setLoopPoints(0, sound.length / 2, 3) + " bad " + track.setLoopPoints(9, 3, 1));
        long start = System.nanoTime();
        track.play();
        int all = sound.length + 3 * (sound.length / 2);
        while (track.getPlaybackHeadPosition() < all && System.nanoTime() - start < 3_000_000_000L) Thread.sleep(5);
        log("head " + (track.getPlaybackHeadPosition() - all) + " in " + near((System.nanoTime() - start) / 1_000_000, 250));
        track.stop();
        log("reload " + track.reloadStaticData());
        track.release();
    }

    private void fast() throws Exception {
        AudioTrack track = builder(AudioFormat.ENCODING_PCM_8BIT, AudioFormat.CHANNEL_OUT_MONO, RATE / 10).build();
        track.setPlaybackParams(new PlaybackParams().setSpeed(2f).setPitch(1f));
        log("speed " + track.getPlaybackParams().getSpeed() + " " + track.getPlaybackParams().getPitch());
        ByteBuffer sound = ByteBuffer.allocateDirect(RATE).order(ByteOrder.nativeOrder());
        long start = System.nanoTime();
        track.play();
        int written = track.write(sound, RATE, AudioTrack.WRITE_BLOCKING);
        log("fast " + written + " in " + near((System.nanoTime() - start) / 1_000_000, 450) + " left " + sound.remaining());
        try {
            track.setPlaybackParams(new PlaybackParams().setSpeed(100f));
        } catch (IllegalArgumentException e) {
            log("too fast");
        }
        track.release();
    }

    private void shapes() throws Exception {
        AudioTrack track = builder(AudioFormat.ENCODING_PCM_16BIT, AudioFormat.CHANNEL_OUT_MONO, RATE / 5).build();
        VolumeShaper shaper = track.createVolumeShaper(new VolumeShaper.Configuration.Builder()
                .setDuration(200).setCurve(new float[] {0f, 1f}, new float[] {0f, 1f})
                .setInterpolatorType(VolumeShaper.Configuration.INTERPOLATOR_TYPE_LINEAR).build());
        float before = shaper.getVolume();
        track.play();
        shaper.apply(VolumeShaper.Operation.PLAY);
        track.write(new short[RATE / 2], 0, RATE / 2);
        log("shape " + before + " to " + shaper.getVolume());
        shaper.close();
        track.release();
    }

    private void record() {
        int smallest = AudioRecord.getMinBufferSize(16000, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
        AudioRecord record = new AudioRecord(MediaRecorder.AudioSource.MIC, 16000, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT, 4 * smallest);
        log("record " + smallest + " state " + record.getState());
        record.startRecording();
        long start = System.nanoTime();
        short[] sound = new short[4800];
        log("read " + record.read(sound, 0, sound.length) + " in " + near((System.nanoTime() - start) / 1_000_000, 300)
                + " state " + record.getRecordingState());
        record.stop();
        record.release();
    }
}
