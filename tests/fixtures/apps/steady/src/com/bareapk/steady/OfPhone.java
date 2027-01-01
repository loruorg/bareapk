package com.bareapk.steady;

import android.media.AudioManager;

/** Plays until somebody stops the app, at the rate of the phone and with as few frames at once as its loudspeaker takes. */
public class OfPhone extends Endless {
    private int ask(String name) {
        return Integer.parseInt(getSystemService(AudioManager.class).getProperty(name));
    }

    @Override
    int rate() {
        return ask(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE);
    }

    @Override
    boolean startMachineCode() throws Exception {
        int block = ask(AudioManager.PROPERTY_OUTPUT_FRAMES_PER_BUFFER);
        log("the phone has " + rate() + " and " + block);
        choose(rate(), block);
        return super.startMachineCode();
    }
}
