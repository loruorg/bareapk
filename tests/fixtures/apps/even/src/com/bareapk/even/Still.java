package com.bareapk.even;

/** The same view, but it draws only after a touch. */
public final class Still extends Even {
    @Override
    boolean moves() {
        return false;
    }
}
