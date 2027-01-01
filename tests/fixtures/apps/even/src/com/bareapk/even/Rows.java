package com.bareapk.even;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.os.Bundle;
import android.widget.ArrayAdapter;
import android.widget.ListView;

/** A list that scrolls by itself, the same way for each beat of the screen. */
public final class Rows extends Activity {
    private static final int COUNT = 100000;
    private static final int STEP = 3;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        String[] names = new String[COUNT];
        for (int i = 0; i < COUNT; i++) {
            names[i] = "Row " + i;
        }
        Roll list = new Roll(this);
        list.setAdapter(new ArrayAdapter<>(this, android.R.layout.simple_list_item_1, names));
        setContentView(list);
        scroll(list);
    }

    private static void scroll(ListView list) {
        list.scrollListBy(STEP);
        list.postOnAnimation(() -> scroll(list));
    }

    private static final class Roll extends ListView {
        private final Fields fields = new Fields();
        private int number;

        Roll(Context context) {
            super(context);
        }

        @Override
        protected void dispatchDraw(Canvas canvas) {
            super.dispatchDraw(canvas);
            fields.draw(canvas, getWidth(), getHeight(), number++, false);
        }
    }
}
