package com.bareapk.sheets;

import android.os.Bundle;

/** Has the folder for pages that belongs to all without a name. */
public class Front extends Sheet {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        show("front", () -> open(Nameless.class));
    }
}
