package com.example.facts;

import android.content.Context;
import android.content.pm.PackageManager;
import android.media.AudioDeviceInfo;
import android.media.AudioManager;
import android.media.AudioTrack;
import java.util.Arrays;

/** The sound: its rate, its steps and its volumes. */
final class Sound {
    private static final Object[][] STREAMS = {
        {"music", AudioManager.STREAM_MUSIC}, {"ring", AudioManager.STREAM_RING}, {"alarm", AudioManager.STREAM_ALARM},
        {"notification", AudioManager.STREAM_NOTIFICATION}, {"voice_call", AudioManager.STREAM_VOICE_CALL},
        {"system", AudioManager.STREAM_SYSTEM},
    };

    private Sound() {}

    @SuppressWarnings("deprecation")
    static void ask(Table table, Context context) {
        AudioManager manager = context.getSystemService(AudioManager.class);
        String rate = "audio.sample_rate";
        table.ask(rate, "AudioManager.getProperty", () -> manager.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE));
        table.ask(rate, "AudioTrack", () -> AudioTrack.getNativeOutputSampleRate(AudioManager.STREAM_MUSIC));
        table.ask(rate, "AAudio", () -> Machine.stream(0));
        table.ask("audio.frames_per_buffer", "AudioManager.getProperty",
                () -> manager.getProperty(AudioManager.PROPERTY_OUTPUT_FRAMES_PER_BUFFER));
        // Phones with a fast way to the speaker take smaller steps there.
        table.ask("audio.frames_per_step", "AAudio", () -> Machine.stream(1));
        for (Object[] stream : STREAMS) {
            table.ask("audio.volumes." + stream[0], "AudioManager", () -> manager.getStreamVolume((int) stream[1]));
        }
        PackageManager packages = context.getPackageManager();
        table.ask("audio.has_low_latency", "hasSystemFeature", () -> packages.hasSystemFeature(PackageManager.FEATURE_AUDIO_LOW_LATENCY));
        table.ask("audio.has_pro", "hasSystemFeature", () -> packages.hasSystemFeature(PackageManager.FEATURE_AUDIO_PRO));
        String headset = "audio.is_headset_plugged";
        table.ask(headset, "AudioManager", manager::isWiredHeadsetOn);
        table.ask(headset, "AudioDeviceInfo", () -> Arrays.stream(manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)).anyMatch(one ->
                one.getType() == AudioDeviceInfo.TYPE_WIRED_HEADSET || one.getType() == AudioDeviceInfo.TYPE_WIRED_HEADPHONES));
    }
}
