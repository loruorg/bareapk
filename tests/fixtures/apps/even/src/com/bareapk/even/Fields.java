package com.bareapk.even;

import android.graphics.Canvas;
import android.graphics.Paint;

/**
 * A number as light and dark fields from left to right: a light one, twelve bits with the smallest first, and a dark one. Below
 * them is a field for the last touch. The places are parts of the height.
 */
final class Fields {
    static final int COUNT = 14;
    static final float TOP = 0.25f;
    static final float BOTTOM = 0.35f;
    static final float END = 0.45f;

    private final Paint paint = new Paint();

    static boolean isLight(int field, int number) {
        return field == 0 || field < COUNT - 1 && (number >> (field - 1) & 1) != 0;
    }

    void draw(Canvas canvas, int width, int height, int number, boolean touched) {
        for (int i = 0; i < COUNT; i++) {
            paint.setColor(isLight(i, number) ? 0xffffffff : 0xff000000);
            canvas.drawRect((float) width * i / COUNT, height * TOP, (float) width * (i + 1) / COUNT, height * BOTTOM, paint);
        }
        paint.setColor(touched ? 0xffffffff : 0xff000000);
        canvas.drawRect(0, height * BOTTOM, width, height * END, paint);
    }
}
