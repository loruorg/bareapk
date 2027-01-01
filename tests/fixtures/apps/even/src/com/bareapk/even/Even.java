package com.bareapk.even;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.os.Bundle;
import android.view.MotionEvent;
import android.view.View;

/** A view that draws itself again for each beat of the screen. */
public class Even extends Activity {
    /** Whether it also draws when nobody touches it. */
    boolean moves() {
        return true;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new Wall(this, moves()));
    }

    private static final class Wall extends View {
        private final Fields fields = new Fields();
        private final boolean moves;
        private int number;
        private boolean touched;

        Wall(Context context, boolean moves) {
            super(context);
            this.moves = moves;
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawColor(0xff406080);
            fields.draw(canvas, getWidth(), getHeight(), number++, touched);
            if (moves) {
                postInvalidateOnAnimation();
            }
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
                touched = !touched;
                invalidate();
            }
            return true;
        }
    }
}
