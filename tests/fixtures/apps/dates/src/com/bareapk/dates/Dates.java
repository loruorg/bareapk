package com.bareapk.dates;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.database.ContentObserver;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.CalendarContract;
import android.provider.CalendarContract.Calendars;
import android.provider.CalendarContract.Events;
import android.provider.CalendarContract.Instances;
import android.provider.CalendarContract.Reminders;
import android.util.Log;
import java.text.SimpleDateFormat;
import java.util.Calendar;
import java.util.Date;
import java.util.GregorianCalendar;
import java.util.Locale;
import java.util.TimeZone;

/** Makes a calendar with events and asks when they are. */
public class Dates extends Activity {
    private static final TimeZone BERLIN = TimeZone.getTimeZone("Europe/Berlin");
    private static final long HOUR = 3_600_000;
    private ContentResolver resolver;
    private boolean told;

    private static void log(String text) {
        Log.i("Dates", text);
    }

    private static long time(int month, int day, int hour) {
        GregorianCalendar c = new GregorianCalendar(BERLIN);
        c.clear();
        c.set(2024, month - 1, day, hour, 0);
        return c.getTimeInMillis();
    }

    private static String text(long time) {
        SimpleDateFormat format = new SimpleDateFormat("MM-dd'T'HH:mm", Locale.ROOT);
        format.setTimeZone(BERLIN);
        return format.format(new Date(time));
    }

    private ContentValues event(long calendar, String title, long start) {
        ContentValues v = new ContentValues();
        v.put(Events.CALENDAR_ID, calendar);
        v.put(Events.TITLE, title);
        v.put(Events.DTSTART, start);
        v.put(Events.EVENT_TIMEZONE, "Europe/Berlin");
        return v;
    }

    /** Titles and times of all that happens between two times. */
    private String between(long from, long to) {
        StringBuilder out = new StringBuilder();
        String[] columns = {Instances.TITLE, Instances.BEGIN, Instances.END, Instances.EVENT_ID};
        try (Cursor c = Instances.query(resolver, columns, from, to)) {
            while (c.moveToNext()) {
                out.append(' ').append(c.getString(0)).append(' ').append(text(c.getLong(1))).append('+')
                        .append((c.getLong(2) - c.getLong(1)) / HOUR);
            }
        }
        return out.toString();
    }

    private void refused(String what, Runnable work) {
        try {
            work.run();
            log(what + " worked");
        } catch (RuntimeException e) {
            log(what + " " + e.getClass().getSimpleName() + " " + e.getMessage());
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        resolver = getContentResolver();
        TimeZone.setDefault(BERLIN);
        resolver.registerContentObserver(CalendarContract.CONTENT_URI, true, new ContentObserver(new Handler(Looper.getMainLooper())) {
            @Override
            public void onChange(boolean own, Uri uri) {
                if (!told) {
                    log("changed " + uri);
                }
                told = true;
            }
        });
        Uri account = Calendars.CONTENT_URI.buildUpon()
                .appendQueryParameter(CalendarContract.CALLER_IS_SYNCADAPTER, "true")
                .appendQueryParameter(Calendars.ACCOUNT_NAME, "test")
                .appendQueryParameter(Calendars.ACCOUNT_TYPE, CalendarContract.ACCOUNT_TYPE_LOCAL).build();
        ContentValues v = new ContentValues();
        v.put(Calendars.ACCOUNT_NAME, "test");
        v.put(Calendars.ACCOUNT_TYPE, CalendarContract.ACCOUNT_TYPE_LOCAL);
        v.put(Calendars.CALENDAR_DISPLAY_NAME, "Work");
        v.put(Calendars.OWNER_ACCOUNT, "test");
        v.put(Calendars.CALENDAR_COLOR, 0xff112233);
        v.put(Calendars.CALENDAR_ACCESS_LEVEL, Calendars.CAL_ACCESS_OWNER);
        v.put(Calendars.SYNC_EVENTS, 1);
        refused("calendar without account", () -> resolver.insert(Calendars.CONTENT_URI, v));
        long calendar = ContentUris.parseId(resolver.insert(account, v));
        try (Cursor c = resolver.query(Calendars.CONTENT_URI, null, Calendars._ID + "=?",
                new String[] {"" + calendar}, null)) {
            c.moveToFirst();
            log("calendar " + c.getString(c.getColumnIndexOrThrow(Calendars.CALENDAR_DISPLAY_NAME)) + " primary "
                    + c.getInt(c.getColumnIndexOrThrow(Calendars.IS_PRIMARY)) + " visible "
                    + c.getInt(c.getColumnIndexOrThrow(Calendars.VISIBLE)));
        }

        ContentValues lunch = event(calendar, "Lunch", time(3, 20, 12));
        refused("event without end", () -> resolver.insert(Events.CONTENT_URI, lunch));
        lunch.put(Events.DTEND, time(3, 20, 13));
        long one = ContentUris.parseId(resolver.insert(Events.CONTENT_URI, lunch));

        ContentValues sport = event(calendar, "Sport", time(3, 21, 18));
        sport.put(Events.DURATION, "P7200S");
        sport.put(Events.RRULE, "FREQ=WEEKLY;BYDAY=TU,TH;COUNT=6");
        long weekly = ContentUris.parseId(resolver.insert(Events.CONTENT_URI, sport));
        ContentValues bad = new ContentValues(sport);
        bad.put(Events.RRULE, "FREQ=OFTEN");
        refused("bad rule", () -> resolver.insert(Events.CONTENT_URI, bad));
        log("march" + between(time(3, 1, 0), time(4, 1, 0)));
        log("april" + between(time(4, 1, 0), time(5, 1, 0)));

        // One day has another hour, and one is left out.
        ContentValues later = new ContentValues();
        later.put(Events.ORIGINAL_INSTANCE_TIME, time(3, 26, 18));
        later.put(Events.DTSTART, time(3, 26, 20));
        later.put(Events.TITLE, "Late sport");
        Uri exception = ContentUris.withAppendedId(Events.CONTENT_EXCEPTION_URI, weekly);
        resolver.insert(exception, later);
        ContentValues none = new ContentValues();
        none.put(Events.ORIGINAL_INSTANCE_TIME, time(3, 28, 18));
        none.put(Events.STATUS, Events.STATUS_CANCELED);
        resolver.insert(exception, none);
        log("changed march" + between(time(3, 21, 0), time(4, 1, 0)));

        ContentValues holiday = event(calendar, "Holiday", 0);
        holiday.put(Events.EVENT_TIMEZONE, "UTC");
        holiday.put(Events.DTSTART, 1_714_521_600_000L);
        holiday.put(Events.DTEND, 1_714_608_000_000L);
        holiday.put(Events.ALL_DAY, 1);
        resolver.insert(Events.CONTENT_URI, holiday);
        Uri days = Instances.CONTENT_BY_DAY_URI.buildUpon().appendPath("2460432").appendPath("2460432").build();
        try (Cursor c = resolver.query(days, new String[] {"title", "startDay", "endDay", "endMinute", "displayColor"},
                null, null, null)) {
            while (c.moveToNext()) {
                log("day " + c.getString(0) + " " + c.getInt(1) + " " + c.getInt(2) + " " + c.getInt(3) + " "
                        + Integer.toHexString(c.getInt(4)));
            }
        }

        ContentValues move = new ContentValues();
        move.put(Events.EVENT_LOCATION, "Canteen");
        log("moved " + resolver.update(ContentUris.withAppendedId(Events.CONTENT_URI, one), move, null, null));
        try (Cursor c = Instances.query(resolver, new String[] {"title", "eventLocation"}, time(3, 1, 0),
                time(4, 1, 0), "canteen")) {
            log("search " + c.getCount() + " " + (c.moveToFirst() ? c.getString(1) : ""));
        }
        log("deleted " + resolver.delete(ContentUris.withAppendedId(Events.CONTENT_URI, weekly), null, null));
        log("left" + between(time(3, 1, 0), time(5, 1, 0)));

        // A reminder that comes in one second.
        long soon = System.currentTimeMillis() + 5 * 60_000 + 1000;
        ContentValues call = event(calendar, "Call", soon);
        call.put(Events.DTEND, soon + HOUR);
        long id = ContentUris.parseId(resolver.insert(Events.CONTENT_URI, call));
        ContentValues reminder = new ContentValues();
        reminder.put(Reminders.EVENT_ID, id);
        reminder.put(Reminders.MINUTES, 5);
        reminder.put(Reminders.METHOD, Reminders.METHOD_ALERT);
        resolver.insert(Reminders.CONTENT_URI, reminder);
        try (Cursor c = resolver.query(Events.CONTENT_URI, new String[] {Events.HAS_ALARM}, "_id=" + id, null, null)) {
            c.moveToFirst();
            log("alarm " + c.getInt(0));
        }
    }
}
