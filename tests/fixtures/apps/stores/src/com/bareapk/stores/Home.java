package com.bareapk.stores;

import android.os.Bundle;

/** Lives in the process of the app. Others ask it, too. */
public class Home extends Base {
    @Override public Bundle call(String method, String argument, Bundle extras) {
        return text("home says " + argument + " from " + place());
    }
}
