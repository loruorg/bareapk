package com.bareapk.once;

/** Can live only once in a process, so the process ends with it. */
public class Once extends Sharp {
    @Override
    String name() {
        return "once";
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        System.exit(0);
    }
}
