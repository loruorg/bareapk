package com.bareapk.once;

import android.view.View;
import android.widget.TextView;

/** Is made again for another density, so that its letters have all pixels of the screen. */
public final class Text extends Sharp {
    @Override
    String name() {
        return "text";
    }

    @Override
    View content() {
        TextView view = new TextView(this);
        view.setText(R.string.name);
        return view;
    }
}
