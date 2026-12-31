package com.bareapk.steady;

/** Plays until somebody stops the app. Its machine code makes 1024 frames at once, and is often late. */
public class Late1024 extends Endless {
    @Override
    int lateBlock() {
        return 1024;
    }
}
