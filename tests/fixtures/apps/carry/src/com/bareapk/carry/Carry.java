package com.bareapk.carry;

import android.app.Activity;
import android.content.ClipData;
import android.graphics.Canvas;
import android.graphics.Point;
import android.os.Bundle;
import android.util.Log;
import android.view.DragEvent;
import android.view.MotionEvent;
import android.view.View;
import android.widget.LinearLayout;

/** A finger carries a text from the upper view to the lower one. */
public final class Carry extends Activity {
    private static void say(String text) {
        Log.i("Carry", text);
    }

    /** A square that the finger holds in its middle. */
    private static final class Shadow extends View.DragShadowBuilder {
        @Override
        public void onProvideShadowMetrics(Point size, Point touch) {
            size.set(300, 300);
            touch.set(150, 150);
        }

        @Override
        public void onDrawShadow(Canvas canvas) {
            canvas.drawColor(0xff2060c0);
        }
    }

    private static boolean touched(View view, MotionEvent event) {
        say("touch " + event.getActionMasked());
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
            ClipData data = ClipData.newPlainText("label", "a text");
            say("started " + view.startDragAndDrop(data, new Shadow(), "local", 0));
        }
        return true;
    }

    private static boolean dragged(View view, DragEvent event) {
        String text = "drag " + event.getAction();
        switch (event.getAction()) {
            case DragEvent.ACTION_DRAG_STARTED:
                text += " " + event.getClipDescription().getLabel() + " " + event.getLocalState();
                break;
            case DragEvent.ACTION_DRAG_LOCATION:
                text += " at " + Math.round(event.getX()) + " " + Math.round(event.getY());
                break;
            case DragEvent.ACTION_DROP:
                text += " " + event.getClipData().getItemAt(0).getText();
                break;
            case DragEvent.ACTION_DRAG_ENDED:
                text += " " + event.getResult();
                break;
            default:
                break;
        }
        say(text);
        return true;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        requestWindowFeature(android.view.Window.FEATURE_NO_TITLE);
        LinearLayout all = new LinearLayout(this);
        all.setOrientation(LinearLayout.VERTICAL);
        View from = new View(this);
        from.setOnTouchListener(Carry::touched);
        View to = new View(this);
        to.setOnDragListener(Carry::dragged);
        for (View view : new View[] {from, to}) {
            all.addView(view, LinearLayout.LayoutParams.MATCH_PARENT, 1000);
        }
        setContentView(all);
        all.post(() -> say("ready"));
    }
}
