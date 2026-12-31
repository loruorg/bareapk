package com.bareapk.drawings;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.AnimatedVectorDrawable;
import android.graphics.drawable.Drawable;
import android.os.Bundle;
import android.util.Log;

/** Makes very many short copies of small drawings. Only a picture frees its native parts, so all of them must end with it. */
public class Drawings extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Drawable first = getDrawable(R.drawable.piece);
        Drawable last = first;
        for (int i = 0; i < 40_000; i++) last = copy(first);
        Log.i("Drawings", "copies " + colors(last) + " " + colors(first));

        AnimatedVectorDrawable moving = null;
        for (int i = 0; i < 2_000; i++) {
            moving = (AnimatedVectorDrawable) copy(getDrawable(R.drawable.moving));
            moving.start();
        }
        Log.i("Drawings", "moving " + moving.isRunning() + " " + colors(copy(first)));
        Log.i("Drawings", "end");
    }

    private Drawable copy(Drawable of) {
        return of.getConstantState().newDrawable(getResources()).mutate();
    }

    /** The colors in the corners: upper left, lower left, upper right, lower right. */
    private static String colors(Drawable of) {
        Bitmap to = Bitmap.createBitmap(16, 16, Bitmap.Config.ARGB_8888);
        of.setBounds(0, 0, 16, 16);
        of.draw(new Canvas(to));
        StringBuilder text = new StringBuilder();
        for (int x : new int[] {1, 14}) {
            for (int y : new int[] {1, 14}) text.append(Integer.toHexString(to.getPixel(x, y))).append(' ');
        }
        return text.toString().trim();
    }
}
