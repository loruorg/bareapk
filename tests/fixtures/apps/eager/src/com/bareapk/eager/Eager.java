package com.bareapk.eager;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.View;

/**
 * Starts a thread while its window is measured, and wants to send it a message before the first picture. Engines of games do so,
 * and throw the message away when the thread has no handler yet. A phone asks the window server in between, which takes long.
 */
public class Eager extends Activity {
    private static final int TIMES = 12;
    private static int shown;
    private static int reached;

    private volatile Handler handler;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        View view = new View(this) {
            private boolean isStarted;

            @Override
            protected void onMeasure(int width, int height) {
                super.onMeasure(width, height);
                if (!isStarted) {
                    isStarted = true;
                    new Thread(Eager.this::listen, "eager").start();
                }
            }
        };
        view.getViewTreeObserver().addOnPreDrawListener(new android.view.ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                view.getViewTreeObserver().removeOnPreDrawListener(this);
                reached += handler != null ? 1 : 0;
                view.post(Eager.this::next);
                return true;
            }
        });
        setContentView(view);
    }

    private void listen() {
        // A busy device needs longer to get here.
        long ready = System.nanoTime() + 2_000_000;
        while (System.nanoTime() < ready) {
            Thread.onSpinWait();
        }
        Looper.prepare();
        handler = new Handler(Looper.myLooper());
        Looper.loop();
    }

    private void next() {
        if (++shown < TIMES) {
            startActivity(new Intent(this, Eager.class));
        } else {
            Log.i("Eager", "heard " + reached + " of " + TIMES);
        }
        finish();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        if (handler != null) {
            handler.getLooper().quit();
        }
    }
}
