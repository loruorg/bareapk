package com.bareapk.apart;

import android.os.Process;
import android.util.Log;

/** The machine code of the app. */
class Code {
    static {
        System.loadLibrary("apart");
    }

    static native int count();
    static native int number();
    static native void fall();
    static native void rest();
    static native void leave();

    static void say(String who) {
        boolean isSame = number() == Process.myPid();
        Log.i("Apart", who + ", call " + count() + ", its own number " + isSame);
    }
}
