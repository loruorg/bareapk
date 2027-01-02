package com.bareapk.records;

import android.app.Activity;
import android.app.Application;
import android.app.Service;
import android.app.role.RoleManager;
import android.content.ContentProviderOperation;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.ContentObserver;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.provider.CalendarContract;
import android.provider.CalendarContract.Events;
import android.provider.CalendarContract.Instances;
import android.provider.CallLog.Calls;
import android.provider.ContactsContract;
import android.provider.ContactsContract.CommonDataKinds.Email;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.ContactsContract.CommonDataKinds.StructuredName;
import android.provider.ContactsContract.Contacts;
import android.provider.ContactsContract.Data;
import android.provider.ContactsContract.PhoneLookup;
import android.provider.ContactsContract.RawContacts;
import android.provider.Telephony;
import android.telecom.TelecomManager;
import android.util.Log;

import java.time.ZoneOffset;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;

/** The contacts, messages, calls and events that the phone has, beside those that the app adds. */
public class Records extends Activity {
    private static final long DAY = 86_400_000;
    /** 5 January 2024 in UTC. */
    private static final long FRIDAY = 1_704_412_800_000L;
    private static final Uri THREADS = Uri.parse("content://mms-sms/conversations?simple=true");

    private final List<ContentObserver> observers = new ArrayList<>();

    private static void say(String text) {
        Log.i("Records", text);
    }

    /** Another process of the app, which sees the same rows. */
    public static final class Beside extends Service {
        @Override
        public void onCreate() {
            tell();
            ContentObserver observer = new ContentObserver(new Handler()) {
                @Override
                public void onChange(boolean own) {
                    tell();
                }
            };
            getContentResolver().registerContentObserver(ContactsContract.AUTHORITY_URI, true, observer);
        }

        private void tell() {
            say(Application.getProcessName() + " sees "
                    + rows(this, Contacts.CONTENT_URI, Contacts.DISPLAY_NAME, null, Contacts.DISPLAY_NAME)
                    + rows(this, Telephony.Sms.CONTENT_URI, null, null, Telephony.Sms.BODY)
                    + rows(this, Calls.CONTENT_URI, Calls.DATE, null, Calls.NUMBER)
                    + rows(this, Events.CONTENT_URI, Events.DTSTART, null, Events.TITLE));
        }

        @Override
        public IBinder onBind(Intent intent) {
            return null;
        }
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        contacts();
        messages();
        calls();
        events();
        try {
            addOwn();
        } catch (Exception e) {
            say("cannot add: " + e);
        }
        watch(ContactsContract.AUTHORITY_URI, this::contacts);
        watch(Telephony.Sms.CONTENT_URI, this::messages);
        watch(Calls.CONTENT_URI, this::calls);
        watch(CalendarContract.CONTENT_URI, this::events);
        say("changed now " + isNow(Calls.CONTENT_URI, Calls.LAST_MODIFIED) + " "
                + isNow(Contacts.CONTENT_URI, Contacts.CONTACT_LAST_UPDATED_TIMESTAMP) + ", in "
                + new Date().toInstant().atZone(ZoneOffset.UTC).getYear());
        say("role for calls " + getSystemService(RoleManager.class).isRoleAvailable(RoleManager.ROLE_DIALER) + ", held by "
                + getSystemService(TelecomManager.class).getDefaultDialerPackage());
    }

    /** If the newest change of a list has the time that the clock of the phone shows. */
    private boolean isNow(Uri address, String column) {
        try (Cursor rows = getContentResolver().query(address, new String[] {column}, null, null, column + " DESC")) {
            return rows.moveToFirst() && Math.abs(rows.getLong(0) - System.currentTimeMillis()) < DAY;
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        if (intent.hasExtra("beside")) {
            // From here on only the other process speaks.
            observers.forEach(getContentResolver()::unregisterContentObserver);
            startService(new Intent(this, Beside.class));
            return;
        }
        contacts();
        messages();
        calls();
        events();
    }

    private void watch(Uri address, Runnable list) {
        ContentObserver observer = new ContentObserver(new Handler()) {
            @Override
            public void onChange(boolean own) {
                list.run();
            }
        };
        observers.add(observer);
        getContentResolver().registerContentObserver(address, true, observer);
    }

    /** Rows of the app itself. Only the app for messages can add one there. */
    private void addOwn() throws Exception {
        ArrayList<ContentProviderOperation> all = new ArrayList<>();
        all.add(ContentProviderOperation.newInsert(RawContacts.CONTENT_URI).withValue(RawContacts.ACCOUNT_NAME, null).build());
        all.add(ContentProviderOperation.newInsert(Data.CONTENT_URI).withValueBackReference(Data.RAW_CONTACT_ID, 0)
                .withValue(Data.MIMETYPE, StructuredName.CONTENT_ITEM_TYPE)
                .withValue(StructuredName.DISPLAY_NAME, "Own Person").build());
        getContentResolver().applyBatch(ContactsContract.AUTHORITY, all);

        ContentValues call = new ContentValues();
        call.put(Calls.NUMBER, "5555550177");
        call.put(Calls.DATE, FRIDAY);
        call.put(Calls.DURATION, 5);
        call.put(Calls.TYPE, Calls.OUTGOING_TYPE);
        getContentResolver().insert(Calls.CONTENT_URI, call);

        ContentValues event = new ContentValues();
        event.put(Events.CALENDAR_ID, 1);
        event.put(Events.TITLE, "Own event");
        event.put(Events.DTSTART, FRIDAY + DAY / 2);
        event.put(Events.DTEND, FRIDAY + DAY / 2);
        event.put(Events.EVENT_TIMEZONE, "UTC");
        getContentResolver().insert(Events.CONTENT_URI, event);

        ContentValues text = new ContentValues();
        text.put(Telephony.Sms.ADDRESS, "5555550177");
        text.put(Telephony.Sms.BODY, "never there");
        say("own message " + getContentResolver().insert(Telephony.Sms.CONTENT_URI, text));
    }

    private String rows(Uri address, String order, String where, String... columns) {
        return rows(this, address, order, where, columns);
    }

    private static String rows(Context context, Uri address, String order, String where, String... columns) {
        StringBuilder out = new StringBuilder("[");
        try (Cursor rows = context.getContentResolver().query(address, columns, where, null, order)) {
            while (rows.moveToNext()) {
                out.append(rows.isFirst() ? "" : ", ");
                for (int i = 0; i < columns.length; i++) {
                    out.append(i == 0 ? "" : "/").append(rows.getString(i));
                }
            }
        } catch (SecurityException e) {
            return "SecurityException";
        }
        return out.append("]").toString();
    }

    private void contacts() {
        say("people " + rows(Contacts.CONTENT_URI, Contacts.DISPLAY_NAME, null, Contacts.DISPLAY_NAME, Contacts.HAS_PHONE_NUMBER));
        say("entries " + rows(RawContacts.CONTENT_URI, RawContacts._ID, null, RawContacts._ID, RawContacts.DISPLAY_NAME_PRIMARY,
                RawContacts.ACCOUNT_TYPE, RawContacts.DELETED));
        say("names " + rows(Data.CONTENT_URI, Data._ID, Data.MIMETYPE + " = '" + StructuredName.CONTENT_ITEM_TYPE + "'",
                StructuredName.PREFIX, StructuredName.GIVEN_NAME, StructuredName.FAMILY_NAME));
        say("numbers " + rows(Phone.CONTENT_URI, Phone._ID, null, Phone.NUMBER, Phone.NORMALIZED_NUMBER, Phone.TYPE));
        say("addresses " + rows(Email.CONTENT_URI, Email._ID, null, Email.ADDRESS, Email.TYPE));
        say("caller " + rows(Uri.withAppendedPath(PhoneLookup.CONTENT_FILTER_URI, Uri.encode("555-555-0102")), null, null,
                PhoneLookup.DISPLAY_NAME, PhoneLookup.NUMBER));
        say("found " + rows(Uri.withAppendedPath(Contacts.CONTENT_FILTER_URI, "sam"), null, null, Contacts.DISPLAY_NAME)
                + rows(Uri.withAppendedPath(Phone.CONTENT_FILTER_URI, "exam"), null, null, Phone.NUMBER));
    }

    private void messages() {
        say("messages " + rows(Telephony.Sms.CONTENT_URI, null, null, Telephony.Sms.ADDRESS, Telephony.Sms.BODY,
                Telephony.Sms.DATE, Telephony.Sms.TYPE, Telephony.Sms.READ, Telephony.Sms.SUBSCRIPTION_ID));
        say("received " + rows(Telephony.Sms.Inbox.CONTENT_URI, "date", null, Telephony.Sms.BODY)
                + ", sent " + rows(Telephony.Sms.Sent.CONTENT_URI, "date", null, Telephony.Sms.BODY));
        say("conversations " + rows(THREADS, null, null, Telephony.Threads.SNIPPET, Telephony.Threads.MESSAGE_COUNT,
                Telephony.Threads.READ));
        try {
            long one = Telephony.Threads.getOrCreateThreadId(this, "+1 (555) 555-0101");
            say("conversation with Ada " + rows(ContentUris.withAppendedId(Telephony.Threads.CONTENT_URI, one), null, null, "body", "type"));
        } catch (SecurityException e) {
            say("conversation with Ada SecurityException");
        }
    }

    private void calls() {
        say("calls " + rows(Calls.CONTENT_URI, Calls.DATE, null, Calls.NUMBER, Calls.CACHED_NAME, Calls.DATE, Calls.DURATION,
                Calls.TYPE, Calls.IS_READ, Calls.COUNTRY_ISO));
        say("calls with Bob " + rows(Uri.withAppendedPath(Calls.CONTENT_FILTER_URI, "%2B15555550103"), null, null, Calls.DURATION));
    }

    private void events() {
        say("calendars " + rows(CalendarContract.Calendars.CONTENT_URI, null, null, CalendarContract.Calendars.CALENDAR_DISPLAY_NAME,
                CalendarContract.Calendars.ACCOUNT_TYPE, CalendarContract.Calendars.IS_PRIMARY));
        say("events " + rows(Events.CONTENT_URI, Events.DTSTART, null, Events.TITLE, Events.EVENT_LOCATION, Events.DTSTART,
                Events.DTEND, Events.ALL_DAY, Events.EVENT_TIMEZONE));
        Uri.Builder when = Instances.CONTENT_URI.buildUpon();
        ContentUris.appendId(when, FRIDAY + DAY);
        ContentUris.appendId(when, FRIDAY + 2 * DAY);
        say("Saturday " + rows(when.build(), Instances.BEGIN, null, Instances.TITLE, Instances.START_DAY, Instances.END_DAY));
    }
}
