package com.example.facts;

import android.app.Activity;
import android.content.res.Configuration;
import android.graphics.Point;
import android.provider.Settings;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.DisplayCutout;
import android.view.RoundedCorner;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.WindowMetrics;
import java.util.Arrays;
import java.util.Locale;

/** The screen, with its sides as the phone is held upright. */
final class Screen {
    private Screen() {}

    private static String upright(int width, int height) {
        return Math.min(width, height) + "x" + Math.max(width, height);
    }

    private static String rounded(float value) {
        return String.format(Locale.ROOT, "%.1f", value);
    }

    private static int dimension(Activity activity, String name) {
        int id = activity.getResources().getIdentifier(name, "dimen", "android");
        return activity.getResources().getDimensionPixelSize(id);
    }

    @SuppressWarnings("deprecation")
    static void ask(Table table, Activity activity) {
        Display display = activity.getDisplay();
        DisplayMetrics real = new DisplayMetrics();
        display.getRealMetrics(real);
        DisplayMetrics own = activity.getResources().getDisplayMetrics();
        Configuration configuration = activity.getResources().getConfiguration();
        WindowManager windows = activity.getSystemService(WindowManager.class);
        WindowMetrics most = windows.getMaximumWindowMetrics();

        String size = "screen.size";
        table.ask(size, "Display.getRealMetrics", () -> upright(real.widthPixels, real.heightPixels));
        table.ask(size, "Display.getRealSize", () -> {
            Point out = new Point();
            display.getRealSize(out);
            return upright(out.x, out.y);
        });
        table.ask(size, "Display.getMode", () -> upright(display.getMode().getPhysicalWidth(), display.getMode().getPhysicalHeight()));
        table.ask(size, "WindowMetrics", () -> upright(most.getBounds().width(), most.getBounds().height()));

        String density = "screen.density";
        table.ask(density, "DisplayMetrics", () -> own.densityDpi);
        table.ask(density, "Display.getRealMetrics", () -> real.densityDpi);
        table.ask(density, "DisplayMetrics.density", () -> Math.round(own.density * 160));
        table.ask(density, "Configuration", () -> configuration.densityDpi);
        table.ask(density, "AConfiguration", () -> Machine.configuration(activity.getAssets(), 0));
        table.ask("screen.dp", "Configuration", () -> configuration.screenWidthDp + "x" + configuration.screenHeightDp);
        table.ask("screen.dp", "AConfiguration", () -> Machine.configuration(activity.getAssets(), 1) + "x"
                + Machine.configuration(activity.getAssets(), 2));
        table.ask("screen.x_dpi", "DisplayMetrics", () -> rounded(own.xdpi));
        table.ask("screen.x_dpi", "Display.getRealMetrics", () -> rounded(real.xdpi));
        table.ask("screen.y_dpi", "DisplayMetrics", () -> rounded(own.ydpi));
        table.ask("screen.y_dpi", "Display.getRealMetrics", () -> rounded(real.ydpi));

        table.ask("screen.refresh_rate", "Display.getRefreshRate", () -> rounded(display.getRefreshRate()));
        table.ask("screen.refresh_rate", "Display.getMode", () -> rounded(display.getMode().getRefreshRate()));
        table.ask("screen.refresh_rates", "getSupportedModes", () -> {
            double[] all = Arrays.stream(display.getSupportedModes()).mapToDouble(Display.Mode::getRefreshRate).sorted().distinct().toArray();
            return Arrays.toString(all);
        });
        table.ask("screen.refresh_rates", "getSupportedRefreshRates", () -> {
            float[] found = display.getSupportedRefreshRates();
            double[] all = new double[found.length];
            for (int i = 0; i < all.length; i++) {
                all[i] = found[i];
            }
            return Arrays.toString(Arrays.stream(all).sorted().distinct().toArray());
        });
        table.ask("screen.hdr", "HdrCapabilities", () -> Arrays.toString(display.getHdrCapabilities().getSupportedHdrTypes()));
        table.ask("screen.is_wide_color", "Display", display::isWideColorGamut);
        table.ask("screen.is_wide_color", "Configuration", configuration::isScreenWideColorGamut);
        table.ask("screen.brightness", "Settings.System", () -> Settings.System.getInt(activity.getContentResolver(), "screen_brightness"));
        table.ask("screen.is_on_timeout_ms", "Settings.System", () -> Settings.System.getInt(activity.getContentResolver(), "screen_off_timeout"));

        WindowInsets insets = most.getWindowInsets();
        int bars = WindowInsets.Type.statusBars();
        int navigation = WindowInsets.Type.navigationBars();
        table.ask("screen.status_bar_height", "WindowInsets", () -> insets.getInsetsIgnoringVisibility(bars).top);
        table.ask("screen.status_bar_height", "status_bar_height", () -> dimension(activity, "status_bar_height"));
        table.ask("screen.navigation_bar_height", "WindowInsets", () -> insets.getInsetsIgnoringVisibility(navigation).bottom);
        table.ask("screen.navigation_bar_height", "navigation_bar_height", () -> dimension(activity, "navigation_bar_height"));
        table.ask("screen.corner_radius", "WindowInsets", () -> corner(insets.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT)));
        table.ask("screen.corner_radius", "Display", () -> corner(display.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT)));
        table.ask("screen.corner_radius", "rounded_corner_radius", () -> dimension(activity, "rounded_corner_radius"));
        table.ask("screen.cutout", "WindowInsets", () -> hole(insets.getDisplayCutout()));
        table.ask("screen.cutout", "Display", () -> hole(display.getCutout()));
    }

    private static int corner(RoundedCorner corner) {
        return corner == null ? 0 : corner.getRadius();
    }

    private static String hole(DisplayCutout cutout) {
        return cutout == null ? "none" : cutout.getBoundingRects().toString();
    }
}
