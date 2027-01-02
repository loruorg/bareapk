package com.bareapk.grips;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

/**
 * Uses objects with a native part for the last time in a call, while another thread collects garbage without a pause. An object stays
 * as long as one of its methods runs, also when that method needs only its native part any more.
 */
public class Grips extends Activity {
    private static final int TIME = 3000;
    private static volatile boolean done;
    private final Bitmap bitmap = Bitmap.createBitmap(32, 32, Bitmap.Config.ARGB_8888);

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Thread collector = new Thread(() -> {
            while (!done) Runtime.getRuntime().gc();
        });
        collector.start();
        new Thread(() -> {
            String found = "all drawn";
            long end = SystemClock.uptimeMillis() + TIME;
            long count = 0;
            try {
                while (SystemClock.uptimeMillis() < end) {
                    for (int i = 0; i < 50; i++) draw(i);
                    count += 50;
                }
            } catch (RuntimeException e) {
                found = e.toString();
            }
            done = true;
            Log.i("Grips", found + ", many " + (count > 1000));
            Log.d("GripsCount", "drawn " + count);
            runOnUiThread(this::finish);
        }).start();
    }

    private void draw(int i) {
        new Canvas(bitmap).drawText("grip", i % 8, 20, new Paint());
        Path path = new Path();
        path.lineTo(i, 5);
        path.transform(turned(i));
        new Canvas(bitmap).drawPath(path, new Paint());
    }

    private static Matrix turned(int i) {
        Matrix matrix = new Matrix();
        matrix.setRotate(i);
        return matrix;
    }
}
