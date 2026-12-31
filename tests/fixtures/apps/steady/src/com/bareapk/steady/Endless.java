package com.bareapk.steady;

/** Plays until somebody stops the app. `cargo xtask sound` listens to it. */
public class Endless extends Steady {
    @Override
    long seconds() {
        return Long.MAX_VALUE / 1000;
    }
}
