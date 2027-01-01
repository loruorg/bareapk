package com.example.facts;

import android.content.Context;
import android.content.res.Configuration;
import android.database.Cursor;
import android.database.sqlite.SQLiteDatabase;
import android.location.Location;
import android.location.LocationManager;
import android.os.SystemClock;
import android.provider.Settings;
import android.text.format.DateFormat;
import java.io.File;
import java.io.IOException;
import java.text.DecimalFormatSymbols;
import java.time.Instant;
import java.time.ZoneId;
import java.util.Calendar;
import java.util.Locale;
import java.util.TimeZone;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** The place, the language, the time and the settings. */
final class Around {
    private Around() {}

    static void ask(Table table, Context context) throws InterruptedException {
        place(table, context);
        region(table, context);
        clock(table, context);
        table.ask("identity.name", "Settings.Global", () -> Settings.Global.getString(context.getContentResolver(), "device_name"));
        table.ask("identity.android_id", "Settings.Secure", () -> Settings.Secure.getString(context.getContentResolver(), "android_id"));
    }

    static void spot(Table table, String way, Location at) {
        table.ask("place.at", way, () -> String.format(Locale.ROOT, "%.4f %.4f", at.getLatitude(), at.getLongitude()));
        table.ask("place.accuracy", way, () -> Math.round(at.getAccuracy()));
        if (at.hasAltitude()) {
            table.ask("place.altitude", way, () -> Math.round(at.getAltitude()));
        }
    }

    private static void place(Table table, Context context) throws InterruptedException {
        LocationManager manager = context.getSystemService(LocationManager.class);
        table.ask("place.is_on", "LocationManager", manager::isLocationEnabled);
        table.ask("place.is_on", "Settings.Secure", () -> Settings.Secure.getInt(context.getContentResolver(), "location_mode") != 0);
        for (String provider : manager.getProviders(true)) {
            if (provider.equals(LocationManager.PASSIVE_PROVIDER)) {
                continue;
            }
            CountDownLatch done = new CountDownLatch(1);
            manager.getCurrentLocation(provider, null, context.getMainExecutor(), at -> {
                if (at != null) {
                    spot(table, provider, at);
                    table.ask("clock.apart", provider, () -> apart(System.currentTimeMillis(), at.getTime()));
                    table.ask("clock.started_apart", provider, () -> apart(SystemClock.elapsedRealtime(), at.getElapsedRealtimeNanos() / 1_000_000));
                }
                done.countDown();
            });
            done.await(8, TimeUnit.SECONDS);
            Location last = manager.getLastKnownLocation(provider);
            if (last != null) {
                spot(table, provider + ", last", last);
            }
        }
    }

    private static void region(Table table, Context context) {
        Configuration own = context.getResources().getConfiguration();
        String locale = "region.locale";
        table.ask(locale, "Locale.getDefault", () -> Locale.getDefault().toLanguageTag());
        table.ask(locale, "Configuration", () -> own.getLocales().get(0).toLanguageTag());
        table.ask(locale, "AConfiguration", () -> Machine.configuration(context.getAssets(), 5));
        table.ask(locale, "persist.sys.locale", () -> Ways.getprop("persist.sys.locale"));
        table.ask("region.decimal_sign", "Java", () -> DecimalFormatSymbols.getInstance().getDecimalSeparator());
        table.ask("region.decimal_sign", "String.format", () -> String.format("%.1f", 0.5).charAt(1));
        String zone = "region.time_zone";
        table.ask(zone, "TimeZone", () -> TimeZone.getDefault().getID());
        table.ask(zone, "ZoneId", () -> ZoneId.systemDefault().getId());
        table.ask(zone, "Calendar", () -> Calendar.getInstance().getTimeZone().getID());
        Ways.property(table, zone, "persist.sys.timezone");
        String offset = "region.offset_s";
        table.ask(offset, "TimeZone", () -> TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 1000);
        table.ask(offset, "localtime of C", Machine::zone);
        table.ask(offset, "date", () -> {
            String text = Ways.run("date", "+%z").trim();
            int all = Integer.parseInt(text.substring(1));
            return (text.startsWith("-") ? -1 : 1) * (all / 100 * 3600 + all % 100 * 60);
        });
        table.ask("region.is_24_hour", "DateFormat", () -> DateFormat.is24HourFormat(context));
        table.ask("region.is_24_hour", "Settings.System", () -> {
            String value = Settings.System.getString(context.getContentResolver(), "time_12_24");
            return value == null ? null : value.equals("24");
        });
        table.ask("region.font_scale", "Configuration", () -> own.fontScale);
        table.ask("region.font_scale", "Settings.System", () -> Settings.System.getFloat(context.getContentResolver(), "font_scale"));
    }

    /** How far a clock is from the first one, in steps of five seconds. */
    private static long apart(long first, long second) {
        return Math.round((second - first) / 5000.0);
    }

    private static void clock(Table table, Context context) {
        String day = "clock.apart";
        table.ask(day, "currentTimeMillis", () -> 0);
        table.ask(day, "Instant", () -> apart(System.currentTimeMillis(), Instant.now().toEpochMilli()));
        table.ask(day, "currentNetworkTimeClock", () -> apart(System.currentTimeMillis(), SystemClock.currentNetworkTimeClock().millis()));
        table.ask(day, "SQLite", () -> apart(System.currentTimeMillis(), ofDatabase()));
        table.ask(day, "clock_gettime", () -> apart(System.currentTimeMillis(), Machine.clock(0)));
        table.ask(day, "gettimeofday", () -> apart(System.currentTimeMillis(), Machine.clock(3)));
        table.ask(day, "time of C", () -> apart(System.currentTimeMillis(), Machine.clock(4)));
        table.ask(day, "date", () -> apart(System.currentTimeMillis(), Long.parseLong(Ways.run("date", "+%s").trim()) * 1000));
        table.ask(day, "a new file", () -> {
            File file = File.createTempFile("now", null, context.getCacheDir());
            long time = file.lastModified();
            return file.delete() ? apart(System.currentTimeMillis(), time) : null;
        });
        table.ask("clock.started_at", "elapsedRealtime", () -> System.currentTimeMillis() - SystemClock.elapsedRealtime());
        table.ask("clock.started_at", "btime in /proc/stat", () -> started() * 1000);
        table.ask("clock.first_boot", "getprop ro.runtime.firstboot", () -> Ways.getprop("ro.runtime.firstboot"));
        // The app was put here for these questions.
        String installed = "clock.was_installed_in_this_hour";
        table.ask(installed, "firstInstallTime", () -> {
            long time = context.getPackageManager().getPackageInfo(context.getPackageName(), 0).firstInstallTime;
            return Math.abs(System.currentTimeMillis() - time) < 3_600_000;
        });
        table.ask(installed, "the command", () -> true);
        String awake = "clock.awake_apart";
        table.ask(awake, "uptimeMillis", () -> 0);
        table.ask(awake, "nanoTime", () -> apart(SystemClock.uptimeMillis(), System.nanoTime() / 1_000_000));
        table.ask(awake, "CLOCK_MONOTONIC", () -> apart(SystemClock.uptimeMillis(), Machine.clock(2)));
        table.ask("clock.sleeps_at_times", "uptimeMillis", () -> SystemClock.uptimeMillis() <= SystemClock.elapsedRealtime());
        table.ask("clock.sleeps_at_times", Phone.REAL, () -> true);
        String start = "clock.started_apart";
        table.ask(start, "elapsedRealtime", () -> 0);
        table.ask(start, "CLOCK_BOOTTIME", () -> apart(SystemClock.elapsedRealtime(), Machine.clock(1)));
        table.ask(start, "sysinfo", () -> apart(SystemClock.elapsedRealtime(), Machine.sysinfo(2) * 1000));
        table.ask(start, "/proc/uptime", () ->
                apart(SystemClock.elapsedRealtime(), (long) (Double.parseDouble(Ways.value("/proc/uptime").split(" ")[0]) * 1000)));
        table.ask(start, "btime in /proc/stat", () -> apart(SystemClock.elapsedRealtime(), System.currentTimeMillis() - started() * 1000));
    }

    private static long ofDatabase() {
        try (SQLiteDatabase base = SQLiteDatabase.create(null); Cursor now = base.rawQuery("SELECT strftime('%s', 'now')", null)) {
            now.moveToFirst();
            return now.getLong(0) * 1000;
        }
    }

    private static long started() throws IOException {
        for (String line : Ways.file("/proc/stat").split("\n")) {
            if (line.startsWith("btime ")) {
                return Long.parseLong(line.substring(6).trim());
            }
        }
        throw new IOException("no btime");
    }
}
