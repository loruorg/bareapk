package com.bareapk.turns;

import android.app.Activity;
import android.graphics.Canvas;
import android.os.Bundle;
import android.view.View;

/** Draws a new picture for each frame, so its thread never rests. */
public final class Restless extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new View(this) {
            @Override
            protected void onDraw(Canvas canvas) {
                canvas.drawColor((int) System.nanoTime());
                invalidate();
            }
        });
    }

    @Override
    protected void onResume() {
        super.onResume();
        Say.it("restless onResume");
    }
}
