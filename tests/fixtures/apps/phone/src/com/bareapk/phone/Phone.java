package com.bareapk.phone;

import android.app.Activity;
import android.content.pm.ActivityInfo;
import android.content.res.AssetManager;
import android.content.res.Configuration;
import android.content.res.Resources;
import android.graphics.Insets;
import android.graphics.Point;
import android.graphics.Rect;
import android.hardware.display.DisplayManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;
import android.view.DisplayCutout;
import android.view.RoundedCorner;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.WindowMetrics;
import java.util.Arrays;

/** Says all that an app hears about the screen of its phone: in Java, by the names of resources, and in machine code. */
public class Phone extends Activity implements DisplayManager.DisplayListener {
    private float rate;
    private boolean told;
    private boolean turned;

    static {
        System.loadLibrary("phone");
    }

    /** What machine code finds. It also listens to the rates of the screen from now on. */
    private static native String ask(AssetManager assets);

    /** The rates that machine code has heard. */
    private static native String rates();

    private static void log(String text) {
        Log.i("Phone", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().setDecorFitsSystemWindows(false);
        WindowManager.LayoutParams params = getWindow().getAttributes();
        params.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        getWindow().setAttributes(params);
        View view = new View(this);
        setContentView(view);
        view.setOnApplyWindowInsetsListener((v, insets) -> {
            if (!told) {
                told = true;
                screen();
                names();
                window(insets);
                log("machine " + ask(getAssets()));
                getSystemService(DisplayManager.class).registerDisplayListener(this, new Handler(Looper.getMainLooper()));
                // The screen of a phone gets the rate that a window asks for.
                params.preferredDisplayModeId = getDisplay().getSupportedModes().length;
                getWindow().setAttributes(params);
            } else if (turned && getResources().getConfiguration().orientation == Configuration.ORIENTATION_LANDSCAPE) {
                turned = false;
                log("turned");
                cutout(getDisplay().getCutout());
                window(insets);
                finish();
            }
            return insets;
        });
    }

    private void screen() {
        Display display = getDisplay();
        metrics("metrics", getResources().getDisplayMetrics());
        DisplayMetrics real = new DisplayMetrics();
        display.getRealMetrics(real);
        metrics("real", real);
        Point size = new Point();
        display.getSize(size);
        log("size " + size.x + 'x' + size.y);
        rate = display.getRefreshRate();
        log("rate " + rate + " mode " + display.getMode().getModeId());
        for (Display.Mode mode : display.getSupportedModes()) {
            log("mode " + mode.getModeId() + ' ' + mode.getPhysicalWidth() + 'x' + mode.getPhysicalHeight() + ' '
                    + mode.getRefreshRate() + " others " + Arrays.toString(mode.getAlternativeRefreshRates()));
        }
        Configuration now = getResources().getConfiguration();
        log("colors wide " + display.isWideColorGamut() + ' ' + now.isScreenWideColorGamut() + " hdr " + display.isHdr() + ' '
                + now.isScreenHdr() + ' ' + Arrays.toString(display.getHdrCapabilities().getSupportedHdrTypes()));
        cutout(display.getCutout());
        StringBuilder corners = new StringBuilder("corners");
        for (int at = RoundedCorner.POSITION_TOP_LEFT; at <= RoundedCorner.POSITION_BOTTOM_LEFT; at++) {
            RoundedCorner corner = display.getRoundedCorner(at);
            corners.append(corner == null ? " none" : " " + corner.getRadius() + '@' + corner.getCenter().x + ',' + corner.getCenter().y);
        }
        log(corners.toString());
        log("configuration " + now.screenWidthDp + 'x' + now.screenHeightDp + " smallest " + now.smallestScreenWidthDp + " density "
                + now.densityDpi);
        log("brightness " + Settings.System.getInt(getContentResolver(), Settings.System.SCREEN_BRIGHTNESS, -1) + " timeout "
                + Settings.System.getInt(getContentResolver(), Settings.System.SCREEN_OFF_TIMEOUT, -1) + " navigation "
                + Settings.Secure.getInt(getContentResolver(), "navigation_mode", -1));
    }

    private static void metrics(String name, DisplayMetrics m) {
        log(name + ' ' + m.widthPixels + 'x' + m.heightPixels + ' ' + m.densityDpi + ' ' + m.density + ' ' + m.xdpi + ' ' + m.ydpi);
    }

    private static void cutout(DisplayCutout cutout) {
        if (cutout == null) {
            log("cutout none");
            return;
        }
        Rect left = cutout.getBoundingRectLeft();
        log("cutout " + cutout.getSafeInsetLeft() + ' ' + cutout.getSafeInsetTop() + ' ' + cutout.getSafeInsetRight() + ' '
                + cutout.getSafeInsetBottom() + " holes " + cutout.getBoundingRects() + " left " + left.toShortString() + " path "
                + (cutout.getCutoutPath() != null));
    }

    /** What apps read that are older than the insets of windows. */
    private void names() {
        Resources all = Resources.getSystem();
        for (String name : new String[] {"status_bar_height", "navigation_bar_height", "rounded_corner_radius"}) {
            log(name + ' ' + all.getDimensionPixelSize(all.getIdentifier(name, "dimen", "android")));
        }
        int shown = all.getIdentifier("config_showNavigationBar", "bool", "android");
        int mode = all.getIdentifier("config_navBarInteractionMode", "integer", "android");
        log("navigation bar " + all.getBoolean(shown) + " mode " + all.getInteger(mode));
    }

    private void window(WindowInsets insets) {
        WindowMetrics metrics = getWindowManager().getCurrentWindowMetrics();
        log("window " + metrics.getBounds().toShortString());
        insets("insets", insets);
        insets("insets of metrics", metrics.getWindowInsets());
    }

    private static void insets(String name, WindowInsets insets) {
        log(name + " above " + text(insets.getInsets(WindowInsets.Type.statusBars())) + " below "
                + text(insets.getInsets(WindowInsets.Type.navigationBars())) + " hole "
                + text(insets.getInsets(WindowInsets.Type.displayCutout())) + " corner "
                + (insets.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT) != null));
    }

    private static String text(Insets i) {
        return "[" + i.left + ' ' + i.top + ' ' + i.right + ' ' + i.bottom + ']';
    }

    @Override
    public void onDisplayChanged(int id) {
        float now = getDisplay().getRefreshRate();
        if (now != rate) {
            rate = now;
            log("rate is now " + now + " mode " + getDisplay().getMode().getModeId());
            turn();
        }
    }

    /** Waits until machine code has heard both rates too, and turns the phone. */
    private void turn() {
        String heard = rates();
        if (heard.trim().split(" ").length < 2) {
            getWindow().getDecorView().postDelayed(this::turn, 20);
            return;
        }
        log("machine heard" + heard);
        turned = true;
        setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE);
    }

    @Override
    public void onDisplayAdded(int id) {}

    @Override
    public void onDisplayRemoved(int id) {}

    @Override
    protected void onDestroy() {
        super.onDestroy();
        log("end");
    }
}
