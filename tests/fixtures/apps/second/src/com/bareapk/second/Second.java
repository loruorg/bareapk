package com.bareapk.second;

import android.app.Activity;
import android.app.Presentation;
import android.graphics.PixelFormat;
import android.graphics.Point;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Display;
import android.view.View;

import java.nio.ByteBuffer;

/** Shows views on a display of its own and reads the pictures. Toolkits show maps and web pages of the platform in this way. */
public final class Second extends Activity {
    private static final int WIDTH = 64;
    private static final int HEIGHT = 48;
    private static final int BLUE = 0xff336699;
    private static final int RED = 0xffcc3300;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private static String added;
    private static boolean isLit;
    private static boolean hasBegun;
    private DisplayManager displays;
    private VirtualDisplay display;
    /** Without this, a collection could take it away, because its surface does not hold it. */
    private ImageReader reader;
    private View view;
    private int last;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new View(this));
        displays = getSystemService(DisplayManager.class);
        displays.registerDisplayListener(new Changes(), handler);
        reader = ImageReader.newInstance(WIDTH, HEIGHT, PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(this::look, handler);
        display = displays.createVirtualDisplay("wall", WIDTH, HEIGHT, 160, reader.getSurface(),
                DisplayManager.VIRTUAL_DISPLAY_FLAG_PRESENTATION, new Light(), handler);
        Display[] all = displays.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION);
        Point size = new Point();
        all[0].getRealSize(size);
        say("display " + all.length + " " + all[0].getName() + " " + size.x + "x" + size.y + " "
                + (all[0].getFlags() == (Display.FLAG_PRIVATE | Display.FLAG_PRESENTATION)));
        show();
    }

    private void show() {
        Presentation presentation = new Presentation(this, display.getDisplay());
        view = new View(presentation.getContext());
        view.setBackgroundColor(BLUE);
        presentation.setContentView(view);
        presentation.setOnDismissListener(dialog -> {
            say("dismissed");
            // The app ends with this one still open.
            display = displays.createVirtualDisplay("stays", WIDTH, HEIGHT, 160, reader.getSurface(), 0);
        });
        presentation.show();
        say("window " + presentation.getResources().getDisplayMetrics().widthPixels + " "
                + presentation.getResources().getConfiguration().screenWidthDp + "dp, screen "
                + (getResources().getDisplayMetrics().widthPixels > WIDTH));
    }

    /** The color in the middle of a new picture. */
    private void look(ImageReader reader) {
        int color;
        try (Image image = reader.acquireLatestImage()) {
            if (image == null) {
                return;
            }
            Image.Plane plane = image.getPlanes()[0];
            ByteBuffer pixels = plane.getBuffer();
            int at = image.getHeight() / 2 * plane.getRowStride() + image.getWidth() / 2 * plane.getPixelStride();
            color = 0xff000000 | (pixels.get(at) & 0xff) << 16 | (pixels.get(at + 1) & 0xff) << 8 | pixels.get(at + 2) & 0xff;
        }
        if (color == last || color != BLUE && color != RED) {
            return;
        }
        last = color;
        say("picture " + Integer.toHexString(color));
        if (color == BLUE) {
            view.setBackgroundColor(RED);
        } else {
            display.setSurface(null);
            handler.post(display::release);
        }
    }

    private static void say(String text) {
        Log.i("Second", text);
    }

    /** Both pieces of news come from the system by a way of their own, so no one is always the first. The next display has only one. */
    private static void sayBegun() {
        if (hasBegun) {
            say(added);
        } else if (added != null && isLit) {
            hasBegun = true;
            say(added);
            say("lit");
        }
    }

    private final class Changes implements DisplayManager.DisplayListener {
        @Override
        public void onDisplayAdded(int id) {
            added = "added " + (id == display.getDisplay().getDisplayId());
            sayBegun();
        }

        @Override
        public void onDisplayChanged(int id) {}

        @Override
        public void onDisplayRemoved(int id) {
            say("removed " + displays.getDisplays().length + " " + displays.getDisplay(id));
        }
    }

    private static final class Light extends VirtualDisplay.Callback {
        @Override
        public void onPaused() {
            say("dark");
        }

        @Override
        public void onResumed() {
            isLit = true;
            sayBegun();
        }
    }
}
