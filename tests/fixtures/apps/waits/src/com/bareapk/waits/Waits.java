package com.bareapk.waits;

import android.app.Activity;
import android.os.Bundle;
import android.view.Choreographer;
import android.widget.ProgressBar;

/**
 * Shows the loading circle of the platform and does nothing else, as an app that waits for a server. After a touch it also draws each frame
 * itself.
 */
public class Waits extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        ProgressBar circle = new ProgressBar(this);
        setContentView(circle);
        circle.setOnClickListener(view -> Choreographer.getInstance().postFrameCallback(new Choreographer.FrameCallback() {
            private int count;

            @Override
            public void doFrame(long time) {
                circle.setAlpha(count++ % 2 == 0 ? 0.9f : 1f);
                Choreographer.getInstance().postFrameCallback(this);
            }
        }));
    }
}
