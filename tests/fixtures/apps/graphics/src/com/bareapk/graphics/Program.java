package com.bareapk.graphics;

import static android.opengl.GLES20.*;

import android.opengl.GLES11Ext;
import android.opengl.GLES20;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.FloatBuffer;

/** Draws a square over the whole surface with one of two programs. */
final class Program {
    private static final String VERTEX =
            "attribute vec2 place; uniform mat4 turn; varying vec2 at;\n"
                    + "void main() { gl_Position = vec4(place, 0.0, 1.0);\n"
                    + "at = (turn * vec4(place * 0.5 + 0.5, 0.0, 1.0)).xy; }";
    private static final String PLAIN =
            "precision mediump float; varying vec2 at; uniform sampler2D picture;\n"
                    + "void main() { gl_FragColor = texture2D(picture, at); }";
    private static final String OUTSIDE =
            "#extension GL_OES_EGL_image_external : require\n"
                    + "precision mediump float; varying vec2 at; uniform samplerExternalOES picture;\n"
                    + "void main() { gl_FragColor = texture2D(picture, at); }";
    private static final String COLOR =
            "precision mediump float; uniform vec4 color; void main() { gl_FragColor = color; }";

    final int name;
    private final FloatBuffer square = ByteBuffer.allocateDirect(32).order(ByteOrder.nativeOrder()).asFloatBuffer();

    private Program(String fragment) {
        name = glCreateProgram();
        for (int[] part : new int[][] {{GL_VERTEX_SHADER, 0}, {GL_FRAGMENT_SHADER, 1}}) {
            int shader = glCreateShader(part[0]);
            glShaderSource(shader, part[1] == 0 ? VERTEX : fragment);
            glCompileShader(shader);
            String log = glGetShaderInfoLog(shader);
            int[] done = new int[1];
            glGetShaderiv(shader, GL_COMPILE_STATUS, done, 0);
            if (done[0] == 0) {
                throw new IllegalStateException(log);
            }
            glAttachShader(name, shader);
        }
        glBindAttribLocation(name, 3, "place");
        glLinkProgram(name);
        square.put(new float[] {-1, -1, 1, -1, -1, 1, 1, 1}).position(0);
    }

    static Program plain() {
        return new Program(PLAIN);
    }

    static Program outside() {
        return new Program(OUTSIDE);
    }

    static Program color(float red, float green, float blue) {
        Program made = new Program(COLOR);
        glUseProgram(made.name);
        glUniform4f(glGetUniformLocation(made.name, "color"), red, green, blue, 1);
        return made;
    }

    void draw(float[] turn) {
        glUseProgram(name);
        int place = glGetUniformLocation(name, "turn");
        if (place >= 0) {
            glUniformMatrix4fv(place, 1, false, turn, 0);
        }
        glVertexAttribPointer(3, 2, GL_FLOAT, false, 0, square);
        glEnableVertexAttribArray(3);
        glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
    }

    /** The color of a pixel, as Android writes colors. */
    static String at(int x, int y) {
        ByteBuffer pixel = ByteBuffer.allocateDirect(4);
        glReadPixels(x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
        return String.format("%02x%02x%02x%02x", pixel.get(3), pixel.get(0), pixel.get(1), pixel.get(2));
    }

    static int texture(int target) {
        int[] names = new int[1];
        GLES20.glGenTextures(1, names, 0);
        glBindTexture(target, names[0]);
        glTexParameteri(target, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(target, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexParameteri(target, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(target, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        return names[0];
    }

    static final int EXTERNAL = GLES11Ext.GL_TEXTURE_EXTERNAL_OES;
}
