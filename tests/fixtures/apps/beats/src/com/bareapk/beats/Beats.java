package com.bareapk.beats;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.view.Choreographer;
import android.view.Gravity;
import android.view.View;
import android.widget.PopupWindow;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.SynchronousQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.locks.LockSupport;

/**
 * Never stands still, with each kind of clock that apps use. Each one logs its beats, so a clock that stops is seen. It also has a small
 * red window, which goes to another place after a tap beside it.
 */
public class Beats extends Activity {
    private static final int PAUSE = 50;

    static void beat(String clock) {
        Log.i("Beats", clock);
    }

    interface Turn {
        void run() throws InterruptedException;
    }

    private static void repeat(String clock, Turn turn) {
        Thread thread = new Thread(() -> {
            try {
                while (true) {
                    turn.run();
                    beat(clock);
                }
            } catch (InterruptedException e) {
                Log.i("Beats", clock + " ends");
            }
        }, clock);
        thread.setDaemon(true);
        thread.start();
    }

    /** Asks for its next frame while it draws, as an animation does. */
    static class Mover extends View {
        private final Paint paint = new Paint();
        private int count;

        Mover(Context context) {
            super(context);
            paint.setColor(Color.rgb(0, 120, 90));
        }

        @Override
        protected void onDraw(Canvas canvas) {
            count++;
            canvas.drawRect(count * 7 % getWidth(), 100, count * 7 % getWidth() + 60, 160, paint);
            invalidate();
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Mover mover = new Mover(this);
        setContentView(mover);
        View red = new View(this);
        red.setBackgroundColor(Color.RED);
        PopupWindow small = new PopupWindow(red, 200, 200);
        mover.post(() -> small.showAtLocation(mover, Gravity.TOP | Gravity.LEFT, 100, 400));
        mover.setOnClickListener(view -> small.update(400, 900, -1, -1));
        Choreographer clock = Choreographer.getInstance();
        clock.postFrameCallback(new Choreographer.FrameCallback() {
            @Override
            public void doFrame(long time) {
                beat("frame");
                clock.postFrameCallbackDelayed(this, PAUSE);
            }
        });
        HandlerThread thread = new HandlerThread("messages");
        thread.start();
        Handler handler = new Handler(thread.getLooper());
        handler.post(new Runnable() {
            @Override
            public void run() {
                beat("message");
                handler.postDelayed(this, PAUSE);
            }
        });
        ScheduledExecutorService plan = Executors.newScheduledThreadPool(1);
        plan.scheduleWithFixedDelay(() -> beat("plan"), PAUSE, PAUSE, TimeUnit.MILLISECONDS);
        repeat("sleep", () -> Thread.sleep(PAUSE));
        repeat("park", () -> LockSupport.parkNanos(PAUSE * 1_000_000L));
        Object lock = new Object();
        repeat("wait", () -> {
            synchronized (lock) {
                lock.wait(PAUSE);
            }
        });
        SynchronousQueue<Integer> queue = new SynchronousQueue<>();
        repeat("give", () -> {
            Thread.sleep(PAUSE);
            queue.put(1);
        });
        repeat("take", queue::take);
    }
}
