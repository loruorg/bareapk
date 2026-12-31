package com.bareapk.steady;

/** Plays until somebody stops the app. Its machine code makes 512 frames at once, and is often late. */
public class Late512 extends Endless {
    @Override
    int lateBlock() {
        return 512;
    }
}
