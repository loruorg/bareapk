package com.bareapk.turning;

import android.app.Activity;
import android.opengl.GLES20;
import android.opengl.GLSurfaceView;
import android.os.Bundle;
import android.util.Log;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.FloatBuffer;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;

/** Shows a picture that changes all the time, with a shader that has much to do for each pixel. */
public final class Turning extends Activity {
    private GLSurfaceView view;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        view = new GLSurfaceView(this);
        view.setEGLContextClientVersion(2);
        view.setRenderer(new Wheel());
        // A surface with fewer pixels has the same place.
        view.setOnClickListener(v -> view.getHolder().setFixedSize(view.getWidth() / 2, view.getHeight() / 2));
        view.setContentDescription("wheel");
        setContentView(view);
    }

    @Override
    protected void onResume() {
        super.onResume();
        view.onResume();
    }

    @Override
    protected void onPause() {
        view.onPause();
        super.onPause();
        Log.i("Turning", "paused");
    }

    private static final class Wheel implements GLSurfaceView.Renderer {
        private static final String CORNERS = "attribute vec2 at; varying vec2 p;"
                + "void main() { p = at; gl_Position = vec4(at, 0.0, 1.0); }";
        private static final String COLOR = "precision highp float; varying vec2 p; uniform float time;"
                + "void main() {"
                + "  vec2 z = p; float n = 0.0;"
                + "  for (int i = 0; i < 48; i++) {"
                + "    z = vec2(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + vec2(cos(time), sin(time)) * 0.7;"
                + "    n += dot(z, z) < 4.0 ? 1.0 : 0.0;"
                + "  }"
                + "  gl_FragColor = vec4(n / 48.0, p * 0.5 + 0.5, 1.0);"
                + "}";
        private final FloatBuffer square = ByteBuffer.allocateDirect(32).order(ByteOrder.nativeOrder()).asFloatBuffer();
        private int time;
        private int frames;

        private static int shader(int kind, String text) {
            int shader = GLES20.glCreateShader(kind);
            GLES20.glShaderSource(shader, text);
            GLES20.glCompileShader(shader);
            return shader;
        }

        @Override
        public void onSurfaceCreated(GL10 gl, EGLConfig config) {
            int program = GLES20.glCreateProgram();
            GLES20.glAttachShader(program, shader(GLES20.GL_VERTEX_SHADER, CORNERS));
            GLES20.glAttachShader(program, shader(GLES20.GL_FRAGMENT_SHADER, COLOR));
            GLES20.glLinkProgram(program);
            GLES20.glUseProgram(program);
            time = GLES20.glGetUniformLocation(program, "time");
            square.put(new float[] {-1, -1, 1, -1, -1, 1, 1, 1}).position(0);
            int at = GLES20.glGetAttribLocation(program, "at");
            GLES20.glEnableVertexAttribArray(at);
            GLES20.glVertexAttribPointer(at, 2, GLES20.GL_FLOAT, false, 0, square);
        }

        @Override
        public void onSurfaceChanged(GL10 gl, int width, int height) {
            GLES20.glViewport(0, 0, width, height);
        }

        @Override
        public void onDrawFrame(GL10 gl) {
            GLES20.glUniform1f(time, frames++ / 50f);
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4);
        }
    }
}
