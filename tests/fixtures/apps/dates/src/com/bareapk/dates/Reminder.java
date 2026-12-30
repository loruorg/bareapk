package com.bareapk.dates;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.provider.CalendarContract;
import android.util.Log;

/** Hears that the time of a reminder has come. */
public class Reminder extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        String time = intent.getData().getLastPathSegment();
        try (Cursor c = context.getContentResolver().query(CalendarContract.CalendarAlerts.CONTENT_URI,
                new String[] {"title", "minutes", "state"}, "alarmTime = ?", new String[] {time}, null)) {
            c.moveToFirst();
            Log.i("Dates", "reminder " + c.getString(0) + " " + c.getInt(1) + " " + c.getInt(2));
        }
    }
}
