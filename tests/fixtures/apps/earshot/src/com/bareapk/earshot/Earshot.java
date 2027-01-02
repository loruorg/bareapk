package com.bareapk.earshot;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioAttributes;
import android.media.AudioDeviceCallback;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioRecord;
import android.media.AudioTrack;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.media.MicrophoneInfo;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;
import android.util.Range;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.TreeSet;

/** Says all that an app hears about the sound and the codecs of its phone, and what it hears when a headset comes and goes. */
public class Earshot extends Activity {
    /** How much an app hears when a headset comes. When it goes, the sound must not reach the loudspeaker, which is one more. */
    private static final int ALL = 5;

    private final Handler main = new Handler(Looper.getMainLooper());
    private final TreeSet<String> news = new TreeSet<>();
    private AudioManager audio;
    private AudioTrack track;
    private boolean listens;

    static {
        System.loadLibrary("earshot");
    }

    private static native int open(int[] numbers);

    private static native int lost();

    private static native int losses();

    private static native int asked();

    private static native String close();

    private static native String codecs();

    private static void log(String text) {
        Log.i("Earshot", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        audio = getSystemService(AudioManager.class);
        try {
            sound();
            volumes();
            outlets();
            list();
            stream();
            listen();
        } catch (Exception e) {
            log("failed: " + e);
            Log.e("EarshotError", "failed", e);
        }
    }

    private void sound() throws Exception {
        log("rate " + audio.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE) + " frames "
                + audio.getProperty(AudioManager.PROPERTY_OUTPUT_FRAMES_PER_BUFFER));
        for (String name : new String[] {"output", "low_latency", "pro"}) {
            log("audio." + name + " " + getPackageManager().hasSystemFeature("android.hardware.audio." + name));
        }
        track = new AudioTrack.Builder().setAudioFormat(new AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build()).build();
        log("track " + track.getSampleRate() + " of " + AudioTrack.getNativeOutputSampleRate(AudioManager.STREAM_MUSIC)
                + " from " + track.getRoutedDevice().getType());
        // A buffer that holds a turn of our own mixer, whatever the phone says of its one.
        int least = AudioTrack.getMinBufferSize(44100, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT);
        log("smallest buffer " + least * 1000 / 2 / 44100 + " ms");
        AudioRecord record = new AudioRecord.Builder().setAudioFormat(new AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_IN_MONO).build()).build();
        log("record " + record.getSampleRate() + " from " + record.getRoutedDevice().getAddress());
        record.release();
    }

    private String setting(String name) {
        return Settings.System.getString(getContentResolver(), name);
    }

    private void volumes() {
        for (int stream = AudioManager.STREAM_VOICE_CALL; stream <= AudioManager.STREAM_NOTIFICATION; stream++) {
            log("volume " + stream + " is " + audio.getStreamVolume(stream) + " of " + audio.getStreamMaxVolume(stream));
        }
        audio.setStreamVolume(AudioManager.STREAM_MUSIC, 6, 0);
        log("music " + audio.getStreamVolume(AudioManager.STREAM_MUSIC) + " setting " + setting("volume_music_speaker")
                + " ring " + setting("volume_ring_speaker"));
    }

    private static String describe(AudioDeviceInfo device) {
        return (device.isSink() ? "out " : "in ") + device.getType() + " " + device.getProductName() + " [" + device.getAddress()
                + "] " + Arrays.toString(device.getSampleRates()) + Arrays.toString(device.getChannelCounts());
    }

    private void outlets() throws Exception {
        for (AudioDeviceInfo device : audio.getDevices(AudioManager.GET_DEVICES_ALL)) {
            log(describe(device));
        }
        for (MicrophoneInfo one : audio.getMicrophones()) {
            log("microphone " + one.getDescription() + " " + one.getType() + " " + one.getLocation() + " " + one.getIndexInTheGroup());
        }
        StringBuilder calls = new StringBuilder("for calls");
        for (AudioDeviceInfo device : audio.getAvailableCommunicationDevices()) calls.append(" ").append(device.getType());
        log(calls + ", now " + audio.getCommunicationDevice().getType() + " speaker " + audio.isSpeakerphoneOn());
        audio.setSpeakerphoneOn(true);
        log("now " + audio.getCommunicationDevice().getType() + " speaker " + audio.isSpeakerphoneOn());
        audio.clearCommunicationDevice();
        log("headset " + audio.isWiredHeadsetOn() + " "
                + registerReceiver(null, new IntentFilter(Intent.ACTION_HEADSET_PLUG)));
    }

    private void list() throws Exception {
        for (MediaCodecInfo info : new MediaCodecList(MediaCodecList.ALL_CODECS).getCodecInfos()) {
            String mime = info.getSupportedTypes()[0];
            MediaCodecInfo.CodecCapabilities can = info.getCapabilitiesForType(mime);
            MediaCodecInfo.VideoCapabilities video = can.getVideoCapabilities();
            String size = video == null ? "" : " " + video.getSupportedWidths().getUpper() + "x" + video.getSupportedHeights().getUpper()
                    + " upright " + video.isSizeSupported(1080, 1920);
            log(info.getName() + (info.isAlias() ? " is " + info.getCanonicalName() : "") + " " + Arrays.toString(info.getSupportedTypes())
                    + (info.isEncoder() ? " encoder" : " decoder") + (info.isVendor() ? " vendor" : "")
                    + (info.isHardwareAccelerated() ? " hardware" : "") + (info.isSoftwareOnly() ? " software" : "") + size
                    + (can.isFeatureSupported("low-latency") ? " at once" : "") + " " + tried(info, mime, video != null));
        }
        MediaCodec first = MediaCodec.createDecoderByType("video/avc");
        log("first " + first.getName() + " " + first.getCodecInfo().isHardwareAccelerated());
        first.release();
        MediaFormat film = MediaFormat.createVideoFormat("video/avc", 1920, 1080);
        log("for a film " + new MediaCodecList(MediaCodecList.REGULAR_CODECS).findDecoderForFormat(film));
        try {
            MediaCodec.createByCodecName("c2.example.avc.decoder.secure").release();
            log("a codec that is not there");
        } catch (IllegalArgumentException e) {
            log("no codec for protected films");
        }
        log("machine " + codecs());
    }

    /** An app counts on each name in the list. */
    private static String tried(MediaCodecInfo info, String mime, boolean film) throws Exception {
        MediaFormat format = MediaFormat.createVideoFormat(mime, 320, 240);
        if (!film) {
            MediaCodecInfo.AudioCapabilities can = info.getCapabilitiesForType(mime).getAudioCapabilities();
            Range<Integer>[] rates = can.getSupportedSampleRateRanges();
            int rate = can.isSampleRateSupported(44100) ? 44100 : rates[rates.length - 1].getUpper();
            format = MediaFormat.createAudioFormat(mime, rate, Math.min(2, can.getMaxInputChannelCount()));
        }
        if (info.isEncoder()) {
            format.setInteger(MediaFormat.KEY_BIT_RATE, 128000);
            if (film) {
                format.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible);
                format.setInteger(MediaFormat.KEY_FRAME_RATE, 30);
                format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1);
            }
        }
        MediaCodec codec = MediaCodec.createByCodecName(info.getName());
        codec.configure(format, null, null, info.isEncoder() ? MediaCodec.CONFIGURE_FLAG_ENCODE : 0);
        codec.start();
        String name = codec.getName().equals(info.getName()) && codec.getCanonicalName().equals(info.getCanonicalName()) ? "works" : codec.getName();
        codec.stop();
        codec.release();
        return name;
    }

    private int typeOf(int id) {
        for (AudioDeviceInfo device : audio.getDevices(AudioManager.GET_DEVICES_ALL)) {
            if (device.getId() == id) return device.getType();
        }
        return -1;
    }

    private void stream() {
        int[] numbers = new int[3];
        int id = open(numbers);
        log("stream " + numbers[0] + " burst " + numbers[1] + " keeps enough " + (numbers[2] == 1) + " to " + typeOf(id));
    }

    private void hear(String text) {
        news.add(text);
        if (news.size() == (audio.isWiredHeadsetOn() ? ALL : ALL + 1)) say();
    }

    private void say() {
        if (news.isEmpty()) return;
        news.forEach(Earshot::log);
        news.clear();
        log("lost " + lost() + ": " + close());
        stream();
    }

    private void listen() {
        audio.registerAudioDeviceCallback(new AudioDeviceCallback() {
            private String types(AudioDeviceInfo[] devices) {
                List<String> all = new ArrayList<>();
                for (AudioDeviceInfo device : devices) all.add(describe(device));
                return all.toString();
            }

            @Override
            public void onAudioDevicesAdded(AudioDeviceInfo[] devices) {
                // The first call has all that are there.
                if (listens) hear("added " + types(devices));
                else ready();
            }

            @Override
            public void onAudioDevicesRemoved(AudioDeviceInfo[] devices) {
                hear("removed " + types(devices));
            }
        }, main);
        track.addOnRoutingChangedListener((AudioTrack.OnRoutingChangedListener) t -> hear("track to " + track.getRoutedDevice().getType()), main);
        audio.addOnCommunicationDeviceChangedListener(getMainExecutor(), device -> hear("calls to " + device.getType()));
        IntentFilter filter = new IntentFilter(Intent.ACTION_HEADSET_PLUG);
        filter.addAction(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
        filter.addAction("android.media.VOLUME_CHANGED_ACTION");
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (intent.getAction().equals(Intent.ACTION_HEADSET_PLUG)) {
                    hear("plug " + intent.getIntExtra("state", -1) + " microphone " + intent.getIntExtra("microphone", -1) + " "
                            + intent.getStringExtra("portName") + " " + audio.isWiredHeadsetOn());
                } else if (intent.getAction().equals(AudioManager.ACTION_AUDIO_BECOMING_NOISY)) {
                    hear("noisy");
                } else if (listens) {
                    log("volume " + intent.getIntExtra("android.media.EXTRA_VOLUME_STREAM_TYPE", -1) + " is "
                            + intent.getIntExtra("android.media.EXTRA_VOLUME_STREAM_VALUE", -1) + " was "
                            + intent.getIntExtra("android.media.EXTRA_PREV_VOLUME_STREAM_VALUE", -1) + " setting " + setting("volume_music_speaker"));
                }
            }
        }, filter);
    }

    private void ready() {
        listens = true;
        new Thread(() -> {
            int told = 0;
            while (true) {
                int times = losses();
                if (times != told) main.post(() -> hear("stream lost " + lost()));
                told = times;
                try {
                    Thread.sleep(5);
                } catch (InterruptedException e) {
                    return;
                }
            }
        }, "stream").start();
        main.postDelayed(() -> log("the stream asks for sound " + (asked() > 0)), 200);
    }
}
