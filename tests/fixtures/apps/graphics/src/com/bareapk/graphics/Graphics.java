package com.bareapk.graphics;

import static android.opengl.GLES20.*;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.SurfaceTexture;
import android.media.ImageReader;
import android.media.ImageWriter;
import android.opengl.EGL14;
import android.opengl.EGLExt;
import android.opengl.GLES30;
import android.opengl.GLSurfaceView;
import android.opengl.GLUtils;
import android.opengl.Matrix;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.view.PixelCopy;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.widget.FrameLayout;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;

/** Draws with OpenGL ES in all the ways that Java code has, and logs what comes out. */
public class Graphics extends Activity {
    private interface Check {
        Object run() throws Exception;
    }

    private static void check(String name, Check check) {
        Object found;
        try {
            found = check.run();
        } catch (Throwable error) {
            found = error;
        }
        Log.i("Graphics", name + " " + found);
    }

    private static float[] same() {
        float[] matrix = new float[16];
        Matrix.setIdentityM(matrix, 0);
        return matrix;
    }

    /** Red above, blue below. */
    private static void paint(Canvas canvas, int width, int height) {
        Paint paint = new Paint();
        paint.setColor(Color.RED);
        canvas.drawRect(0, 0, width, height / 2, paint);
        paint.setColor(Color.BLUE);
        canvas.drawRect(0, height / 2, width, height, paint);
    }

    private static String memory() {
        Offscreen screen = new Offscreen(null);
        int[] size = new int[2];
        EGL14.eglQuerySurface(screen.display, screen.surface, EGL14.EGL_WIDTH, size, 0);
        EGL14.eglQuerySurface(screen.display, screen.surface, EGL14.EGL_HEIGHT, size, 1);
        glClearColor(0, 1, 0, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        String before = Program.at(0, 0);
        Program.color(1, 0, 1).draw(same());
        String out = size[0] + "x" + size[1] + " " + before + " " + Program.at(15, 15) + " " + glGetError();
        glEnable(1);
        out += " " + glGetError() + " " + glGetError();
        out += " " + glGetString(GL_VERSION).startsWith("OpenGL ES ");
        screen.close();
        return out + " " + EGL14.eglGetCurrentContext().equals(EGL14.EGL_NO_CONTEXT);
    }

    private static String bitmap() {
        Offscreen screen = new Offscreen(null);
        Bitmap bitmap = Bitmap.createBitmap(3, 4, Bitmap.Config.ARGB_8888);
        paint(new Canvas(bitmap), 3, 4);
        Program.texture(GL_TEXTURE_2D);
        GLUtils.texImage2D(GL_TEXTURE_2D, 0, bitmap, 0);
        Program.plain().draw(same());
        String out = Program.at(8, 2) + " " + Program.at(8, 13) + " " + glGetError();
        screen.close();
        return out;
    }

    /** A canvas draws into a texture. The matrix of the texture puts its first row at the top. */
    private static String outside() throws Exception {
        Offscreen screen = new Offscreen(null);
        int name = Program.texture(Program.EXTERNAL);
        SurfaceTexture texture = new SurfaceTexture(name);
        texture.setDefaultBufferSize(8, 8);
        HandlerThread thread = new HandlerThread("pictures");
        thread.start();
        CountDownLatch came = new CountDownLatch(1);
        texture.setOnFrameAvailableListener(t -> came.countDown(), new Handler(thread.getLooper()));
        Surface surface = new Surface(texture);
        Canvas canvas = surface.lockCanvas(null);
        paint(canvas, 8, 8);
        surface.unlockCanvasAndPost(canvas);
        boolean heard = came.await(10, TimeUnit.SECONDS);
        texture.updateTexImage();
        float[] turn = new float[16];
        texture.getTransformMatrix(turn);
        Program program = Program.outside();
        program.draw(turn);
        String out = heard + " " + Program.at(8, 13) + " " + Program.at(8, 2);
        program.draw(same());
        out += " " + Program.at(8, 13) + " " + glGetError();
        surface.release();
        texture.release();
        thread.quit();
        screen.close();
        return out;
    }

    /** A finished picture goes into a texture to which nobody gave a size, as those of a film do. It keeps its own size. */
    private static String unsized() throws Exception {
        Offscreen screen = new Offscreen(null);
        SurfaceTexture texture = new SurfaceTexture(Program.texture(Program.EXTERNAL));
        Surface surface = new Surface(texture);
        ImageReader from = ImageReader.newInstance(8, 8, PixelFormat.RGBA_8888, 2);
        Canvas canvas = from.getSurface().lockCanvas(null);
        paint(canvas, 8, 8);
        from.getSurface().unlockCanvasAndPost(canvas);
        ImageWriter to = ImageWriter.newInstance(surface, 2, PixelFormat.RGBA_8888);
        to.queueInputImage(from.acquireNextImage());
        texture.updateTexImage();
        float[] turn = new float[16];
        texture.getTransformMatrix(turn);
        Program.outside().draw(turn);
        String out = Program.at(8, 13) + " " + Program.at(8, 2) + " " + glGetError();
        to.close();
        from.close();
        surface.release();
        texture.release();
        screen.close();
        return out;
    }

    /** Draws a picture into a window on a thread of its own. */
    private static void make(Object window, long time) throws Exception {
        Thread maker = new Thread(() -> {
            Offscreen other = new Offscreen(window);
            if (time != 0) EGLExt.eglPresentationTimeANDROID(other.display, other.surface, time);
            other.show();
            other.close();
        });
        maker.start();
        maker.join();
    }

    /** A picture has the time that its maker says, or that at which it came. An encoder needs the first one. */
    private static String times() throws Exception {
        final long said = 123_456_789_012_345L;
        Offscreen screen = new Offscreen(null);
        SurfaceTexture texture = new SurfaceTexture(Program.texture(Program.EXTERNAL));
        texture.setDefaultBufferSize(8, 8);
        String out = "" + texture.getTimestamp();
        long before = System.nanoTime();
        make(texture, 0);
        texture.updateTexImage();
        out += " " + (texture.getTimestamp() >= before && texture.getTimestamp() <= System.nanoTime());
        make(texture, said);
        texture.updateTexImage();
        out += " " + (texture.getTimestamp() == said);
        ImageReader reader = ImageReader.newInstance(8, 8, PixelFormat.RGBA_8888, 2);
        make(reader.getSurface(), said);
        out += " " + (reader.acquireNextImage().getTimestamp() == said);
        reader.close();
        texture.release();
        screen.close();
        return out;
    }

    /** Two pictures come before somebody takes one. Both are seen, in their order. */
    private static String order() {
        Offscreen screen = new Offscreen(null);
        SurfaceTexture texture = new SurfaceTexture(Program.texture(Program.EXTERNAL));
        texture.setDefaultBufferSize(8, 8);
        Surface surface = new Surface(texture);
        for (int color : new int[] {Color.RED, Color.BLUE}) {
            Canvas canvas = surface.lockCanvas(null);
            canvas.drawColor(color);
            surface.unlockCanvasAndPost(canvas);
        }
        Program program = Program.outside();
        String out = "";
        for (int i = 0; i < 3; i++) {
            texture.updateTexImage();
            program.draw(same());
            out += Program.at(8, 8) + " ";
        }
        out += glGetError();
        surface.release();
        texture.release();
        screen.close();
        return out;
    }

    /** One context draws into the texture of another one. */
    private static String chain() throws Exception {
        Offscreen screen = new Offscreen(null);
        SurfaceTexture texture = new SurfaceTexture(false);
        texture.setDefaultBufferSize(8, 8);
        CountDownLatch done = new CountDownLatch(1);
        new Thread(() -> {
            Offscreen other = new Offscreen(texture);
            glEnable(GL_SCISSOR_TEST);
            glScissor(0, 0, 8, 4);
            glClearColor(1, 1, 0, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glScissor(0, 4, 8, 4);
            glClearColor(0, 1, 1, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            other.show();
            other.close();
            done.countDown();
        }).start();
        done.await(10, TimeUnit.SECONDS);
        texture.attachToGLContext(Program.texture(Program.EXTERNAL));
        texture.updateTexImage();
        float[] turn = new float[16];
        texture.getTransformMatrix(turn);
        Program.outside().draw(turn);
        String out = Program.at(8, 2) + " " + Program.at(8, 13) + " " + glGetError();
        texture.detachFromGLContext();
        texture.release();
        screen.close();
        return out;
    }

    /** What a renderer sees, and what stands on the screen after it. */
    private void view(GLSurfaceView view, CountDownLatch drawn) {
        view.setEGLContextClientVersion(3);
        view.setEGLConfigChooser(8, 8, 8, 0, 16, 0);
        view.setRenderer(new GLSurfaceView.Renderer() {
            private int frames;

            @Override
            public void onSurfaceCreated(GL10 gl, EGLConfig config) {
                int[] version = new int[1];
                glGetIntegerv(GLES30.GL_MAJOR_VERSION, version, 0);
                Log.i("Graphics", "created " + version[0] + " " + (gl.glGetString(GL_VENDOR) != null));
            }

            @Override
            public void onSurfaceChanged(GL10 gl, int width, int height) {
                glViewport(0, 0, width, height);
                Log.i("Graphics", "changed " + width + "x" + height);
            }

            @Override
            public void onDrawFrame(GL10 gl) {
                glClearColor(0, 0.4f, 0.8f, 1);
                glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
                if (++frames == 3) {
                    drawn.countDown();
                }
            }
        });
    }

    private static String copy(GLSurfaceView view) throws Exception {
        Bitmap to = Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888);
        HandlerThread thread = new HandlerThread("copy");
        thread.start();
        CountDownLatch done = new CountDownLatch(1);
        int[] result = {-1};
        PixelCopy.request(view, to, r -> {
            result[0] = r;
            done.countDown();
        }, new Handler(thread.getLooper()));
        done.await(10, TimeUnit.SECONDS);
        thread.quit();
        return result[0] + " " + Integer.toHexString(to.getPixel(1, 1));
    }

    private static void drawInto(SurfaceTexture texture) {
        Offscreen screen = new Offscreen(texture);
        glClearColor(1, 0.4f, 0, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        screen.show();
        screen.close();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        FrameLayout all = new FrameLayout(this);
        GLSurfaceView view = new GLSurfaceView(this);
        CountDownLatch drawn = new CountDownLatch(1);
        view(view, drawn);
        all.addView(view, new FrameLayout.LayoutParams(200, 100));
        // This one covers a part of the surface behind the window.
        View above = new View(this);
        above.setBackgroundColor(Color.WHITE);
        all.addView(above, new FrameLayout.LayoutParams(50, 50));
        TextureView texture = new TextureView(this);
        FrameLayout.LayoutParams below = new FrameLayout.LayoutParams(200, 100);
        below.topMargin = 100;
        all.addView(texture, below);
        CountDownLatch shown = new CountDownLatch(1);
        texture.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture made, int width, int height) {
                new Thread(() -> drawInto(made)).start();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture made, int width, int height) {}

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture made) {
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture made) {
                shown.countDown();
            }
        });
        new Thread(() -> {
            check("memory", Graphics::memory);
            check("bitmap", Graphics::bitmap);
            check("outside", Graphics::outside);
            check("unsized", Graphics::unsized);
            check("chain", Graphics::chain);
            check("times", Graphics::times);
            check("order", Graphics::order);
            runOnUiThread(() -> setContentView(all));
            check("drawn", () -> drawn.await(10, TimeUnit.SECONDS));
            check("copy", () -> copy(view));
            check("shown", () -> shown.await(10, TimeUnit.SECONDS));
            check("texture", () -> Integer.toHexString(texture.getBitmap(4, 4).getPixel(2, 2)));
            Log.i("Graphics", "end");
        }).start();
    }
}
