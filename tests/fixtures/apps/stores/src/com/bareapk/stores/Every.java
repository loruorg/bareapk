package com.bareapk.stores;

import android.os.Bundle;

/** Each process has one of its own. */
public class Every extends Base {
    @Override public Bundle call(String method, String argument, Bundle extras) {
        return text("every from " + place());
    }
}
