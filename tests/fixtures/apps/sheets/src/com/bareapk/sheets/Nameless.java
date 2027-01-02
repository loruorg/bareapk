package com.bareapk.sheets;

import android.os.Bundle;

/** Wants the folder that the first process has. */
public class Nameless extends Sheet {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        say("same agent " + hasSameAgent());
        try {
            show("nameless", () -> say("a page without a folder"));
        } catch (RuntimeException e) {
            say(e.toString().replaceAll("pid \\d+", "pid N"));
        }
        open(Named.class);
    }
}
