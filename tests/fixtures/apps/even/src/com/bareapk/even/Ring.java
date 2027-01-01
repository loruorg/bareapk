package com.bareapk.even;

import android.app.Activity;
import android.opengl.GLES20;
import android.opengl.GLSurfaceView;
import android.os.Bundle;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;

/** Draws with OpenGL on a thread of its own, one picture after the other, as games do. */
public final class Ring extends Activity {
    private volatile boolean touched;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        GLSurfaceView view = new GLSurfaceView(this);
        view.setEGLContextClientVersion(2);
        view.setRenderer(new Painter());
        view.setOnTouchListener((v, event) -> {
            if (event.getActionMasked() == 0) {
                touched = !touched;
            }
            return true;
        });
        setContentView(view);
    }

    private final class Painter implements GLSurfaceView.Renderer {
        private int width;
        private int height;
        private int number;

        private void fill(float left, float top, float right, float bottom, boolean light) {
            int x = (int) (left * width);
            int y = (int) ((1 - bottom) * height);
            GLES20.glScissor(x, y, (int) (right * width) - x, (int) ((1 - top) * height) - y);
            float color = light ? 1 : 0;
            GLES20.glClearColor(color, color, color, 1);
            GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT);
        }

        @Override
        public void onSurfaceCreated(GL10 gl, EGLConfig config) {
        }

        @Override
        public void onSurfaceChanged(GL10 gl, int width, int height) {
            this.width = width;
            this.height = height;
            GLES20.glViewport(0, 0, width, height);
        }

        @Override
        public void onDrawFrame(GL10 gl) {
            GLES20.glDisable(GLES20.GL_SCISSOR_TEST);
            GLES20.glClearColor(0.25f, 0.4f, 0.5f, 1);
            GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT);
            GLES20.glEnable(GLES20.GL_SCISSOR_TEST);
            for (int i = 0; i < Fields.COUNT; i++) {
                float left = (float) i / Fields.COUNT;
                float right = (float) (i + 1) / Fields.COUNT;
                fill(left, Fields.TOP, right, Fields.BOTTOM, Fields.isLight(i, number));
            }
            fill(0, Fields.BOTTOM, 1, Fields.END, touched);
            number++;
        }
    }
}
