package com.bareapk.people;

import android.app.Activity;
import android.content.ContentProviderOperation;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.OperationApplicationException;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.net.Uri;
import android.os.Bundle;
import android.os.RemoteException;
import android.provider.CallLog.Calls;
import android.provider.ContactsContract;
import android.provider.ContactsContract.AggregationExceptions;
import android.provider.ContactsContract.CommonDataKinds.Callable;
import android.provider.ContactsContract.CommonDataKinds.Email;
import android.provider.ContactsContract.CommonDataKinds.GroupMembership;
import android.provider.ContactsContract.CommonDataKinds.Note;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.ContactsContract.CommonDataKinds.Photo;
import android.provider.ContactsContract.CommonDataKinds.StructuredName;
import android.provider.ContactsContract.Contacts;
import android.provider.ContactsContract.Data;
import android.provider.ContactsContract.DeletedContacts;
import android.provider.ContactsContract.Groups;
import android.provider.ContactsContract.PhoneLookup;
import android.provider.ContactsContract.RawContacts;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;

/** Writes and reads people and calls, as a list of contacts and a program that synchronizes them do. */
public final class People extends Activity {
    private ContentResolver resolver;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        resolver = getContentResolver();
        try {
            long ada = names();
            joins(ada);
            search();
            batches();
            pictures(ada);
            groups();
            deletes(ada);
            calls();
        } catch (IOException | RemoteException | OperationApplicationException e) {
            say("failed " + e);
        }
    }

    /** A whole name has parts, and a number its form for all countries. */
    private long names() {
        long ada = person("work", "Dr. Ada King Jr.");
        Uri name = Uri.withAppendedPath(ContentUris.withAppendedId(RawContacts.CONTENT_URI, ada), "data");
        say("parts " + row(name, "data4", "data2", "data3", "data6"));
        add(ada, Phone.CONTENT_ITEM_TYPE, "+49 (30) 123-4567", Phone.TYPE_WORK);
        add(ada, Email.CONTENT_ITEM_TYPE, "ada@example.org", Email.TYPE_WORK);
        add(ada, Note.CONTENT_ITEM_TYPE, "The lazy dog jumps over the quick brown fox.", 0);
        say("number " + row(Phone.CONTENT_URI, Phone.NORMALIZED_NUMBER));
        Uri contact = contact(ada);
        say("person " + row(contact, "display_name", "display_name_alt", "sort_key", "phonebook_label",
                "display_name_source", "has_phone_number"));
        ContentValues family = new ContentValues();
        family.put(StructuredName.FAMILY_NAME, "Lovelace");
        resolver.update(Data.CONTENT_URI, family, "raw_contact_id=? AND mimetype=?",
                new String[] {"" + ada, StructuredName.CONTENT_ITEM_TYPE});
        say("renamed " + row(contact, "display_name"));
        return ada;
    }

    /** Two accounts have entries for the same person. */
    private void joins(long ada) {
        long home = person("home", "Lovelace, Ada");
        say("same name " + contact(ada).equals(contact(home)) + " " + count(Contacts.CONTENT_URI, null));
        long old = ContentUris.parseId(contact(ada));
        join(ada, home, AggregationExceptions.TYPE_KEEP_SEPARATE);
        say("apart " + count(Contacts.CONTENT_URI, null) + " " + (ContentUris.parseId(contact(ada)) == old));
        long other = ContentUris.parseId(contact(home));
        Uri lookup = Contacts.getLookupUri(resolver, contact(home));
        join(ada, home, AggregationExceptions.TYPE_KEEP_TOGETHER);
        say("together " + count(Contacts.CONTENT_URI, null) + " " + contact(ada).equals(contact(home))
                + " " + Contacts.lookupContact(resolver, lookup).equals(contact(ada))
                + " " + count(DeletedContacts.CONTENT_URI, "contact_id=" + other));
        ContentValues star = new ContentValues();
        star.put(Contacts.STARRED, 1);
        resolver.update(contact(ada), star, null, null);
        say("star " + count(RawContacts.CONTENT_URI, "starred=1 AND dirty=1"));
        say("account " + count(of(RawContacts.CONTENT_URI, "home"), null) + " "
                + count(of(Contacts.CONTENT_URI, "home"), null) + " " + count(of(Data.CONTENT_URI, "none"), null));
    }

    private void search() {
        person("work", "Zoë Berg");
        person("work", "émile Adler");
        person("work", "Bob Adler");
        String[] shown = {Contacts.DISPLAY_NAME, "snippet"};
        for (String text : new String[] {"over", "zoe", "30 12", "exam", "nobody"}) {
            Uri uri = Uri.withAppendedPath(Contacts.CONTENT_FILTER_URI, Uri.encode(text));
            say("found " + text + ": " + rows(uri, shown, null, null));
        }
        Uri caller = Uri.withAppendedPath(PhoneLookup.CONTENT_FILTER_URI, "0301234567");
        say("caller " + rows(caller, new String[] {"display_name", "number"}, null, null));
        Uri called = Uri.withAppendedPath(Callable.CONTENT_FILTER_URI, "love");
        say("callable " + rows(called, new String[] {"data1"}, null, null));
        say("order " + rows(Contacts.CONTENT_URI, new String[] {"display_name"}, null,
                "display_name COLLATE LOCALIZED ASC"));
        Uri sections = Contacts.CONTENT_URI.buildUpon()
                .appendQueryParameter(Contacts.EXTRA_ADDRESS_BOOK_INDEX, "true").build();
        try (Cursor c = resolver.query(sections, new String[] {"_id"}, null, null, null)) {
            say("sections " + Arrays.toString(c.getExtras().getStringArray(Contacts.EXTRA_ADDRESS_BOOK_INDEX_TITLES))
                    + Arrays.toString(c.getExtras().getIntArray(Contacts.EXTRA_ADDRESS_BOOK_INDEX_COUNTS)));
        }
    }

    /** All operations of a batch happen, or none of them. */
    private void batches() throws RemoteException, OperationApplicationException {
        int before = count(RawContacts.CONTENT_URI, null);
        ArrayList<ContentProviderOperation> all = new ArrayList<>();
        all.add(ContentProviderOperation.newInsert(RawContacts.CONTENT_URI)
                .withValue(RawContacts.ACCOUNT_NAME, "work").withValue(RawContacts.ACCOUNT_TYPE, "test").build());
        all.add(ContentProviderOperation.newInsert(Data.CONTENT_URI)
                .withValueBackReference(Data.RAW_CONTACT_ID, 0)
                .withValue(Data.MIMETYPE, StructuredName.CONTENT_ITEM_TYPE)
                .withValue(StructuredName.DISPLAY_NAME, "Carl Batch").build());
        resolver.applyBatch(ContactsContract.AUTHORITY, all);
        say("batch " + (count(RawContacts.CONTENT_URI, null) - before) + " "
                + count(Contacts.CONTENT_URI, "display_name='Carl Batch'"));
        all.add(ContentProviderOperation.newAssertQuery(RawContacts.CONTENT_URI).withExpectedCount(0).build());
        try {
            resolver.applyBatch(ContactsContract.AUTHORITY, all);
            say("no fault");
        } catch (OperationApplicationException e) {
            say("broken batch " + (count(RawContacts.CONTENT_URI, null) - before) + " "
                    + count(Contacts.CONTENT_URI, "display_name='Carl Batch'"));
        }
    }

    private void pictures(long ada) throws IOException {
        Bitmap picture = Bitmap.createBitmap(900, 600, Bitmap.Config.ARGB_8888);
        picture.eraseColor(0xff336699);
        ByteArrayOutputStream file = new ByteArrayOutputStream();
        picture.compress(Bitmap.CompressFormat.PNG, 100, file);
        ContentValues row = new ContentValues();
        row.put(Data.RAW_CONTACT_ID, ada);
        row.put(Data.MIMETYPE, Photo.CONTENT_ITEM_TYPE);
        row.put(Photo.PHOTO, file.toByteArray());
        resolver.insert(Data.CONTENT_URI, row);
        try (InputStream small = Contacts.openContactPhotoInputStream(resolver, contact(ada));
                InputStream large = Contacts.openContactPhotoInputStream(resolver, contact(ada), true)) {
            say("pictures " + size(small) + " " + size(large));
        }
        try (Cursor c = resolver.query(contact(ada), new String[] {Contacts.LOOKUP_KEY}, null, null, null)) {
            c.moveToFirst();
            Uri card = Uri.withAppendedPath(Contacts.CONTENT_VCARD_URI, c.getString(0))
                    .buildUpon().appendQueryParameter("no_photo", "true").build();
            try (InputStream in = resolver.openInputStream(card)) {
                String text = new String(in.readAllBytes(), StandardCharsets.UTF_8);
                say("card " + text.trim().replace("\r\n", "|"));
            }
        }
    }

    /** A group is known by the name that a server gives it, also before it is there. */
    private void groups() {
        long carl = person("work", "Dora Club");
        ContentValues row = new ContentValues();
        row.put(Data.RAW_CONTACT_ID, carl);
        row.put(Data.MIMETYPE, GroupMembership.CONTENT_ITEM_TYPE);
        row.put(GroupMembership.GROUP_SOURCE_ID, "g1");
        Uri member = resolver.insert(Data.CONTENT_URI, row);
        say("group " + rows(Groups.CONTENT_URI, new String[] {"sourceid", "account_name"}, null, null) + " "
                + row(member, GroupMembership.GROUP_SOURCE_ID));
        say("counted " + rows(Groups.CONTENT_SUMMARY_URI, new String[] {"summ_count", "summ_phones"}, null, null));
    }

    /** A server hears later that somebody is gone. */
    private void deletes(long ada) {
        Uri raw = ContentUris.withAppendedId(RawContacts.CONTENT_URI, ada);
        long contact = ContentUris.parseId(contact(ada));
        say("deleted " + resolver.delete(contact(ada), null, null) + " " + row(raw, "deleted", "contact_id") + " "
                + count(DeletedContacts.CONTENT_URI, "contact_id=" + contact));
        Uri sync = raw.buildUpon().appendQueryParameter(ContactsContract.CALLER_IS_SYNCADAPTER, "true").build();
        say("forgotten " + resolver.delete(sync, null, null) + " " + count(raw, null));
        try {
            resolver.insert(Contacts.CONTENT_URI, new ContentValues());
        } catch (UnsupportedOperationException e) {
            say("no insert: " + e.getMessage());
        }
    }

    private void calls() {
        ContentValues call = new ContentValues();
        call.put(Calls.NUMBER, "555 1234");
        call.put(Calls.TYPE, Calls.OUTGOING_TYPE);
        call.put(Calls.DATE, 1000L);
        call.put(Calls.DURATION, 5L);
        Uri one = resolver.insert(Calls.CONTENT_URI, call);
        long before = Long.parseLong(row(one, Calls.LAST_MODIFIED));
        call.put(Calls.DURATION, 6L);
        int changed = resolver.update(one, call, null, null);
        say("call " + changed + " " + row(one, Calls.NUMBER, Calls.DURATION, Calls.TYPE) + " "
                + (Long.parseLong(row(one, Calls.LAST_MODIFIED)) > before));
        say("calls " + resolver.delete(Calls.CONTENT_URI, "_id=" + ContentUris.parseId(one), null) + " "
                + count(Calls.CONTENT_URI, null));
    }

    /** Adds an entry of an account. The address names the account. */
    private long person(String account, String name) {
        long raw = ContentUris.parseId(resolver.insert(of(RawContacts.CONTENT_URI, account), new ContentValues()));
        add(raw, StructuredName.CONTENT_ITEM_TYPE, name, 0);
        return raw;
    }

    private static Uri of(Uri uri, String account) {
        return uri.buildUpon().appendQueryParameter(RawContacts.ACCOUNT_NAME, account)
                .appendQueryParameter(RawContacts.ACCOUNT_TYPE, "test").build();
    }

    private void add(long raw, String type, String value, int kind) {
        ContentValues row = new ContentValues();
        row.put(Data.RAW_CONTACT_ID, raw);
        row.put(Data.MIMETYPE, type);
        row.put(Data.DATA1, value);
        if (kind != 0) {
            row.put(Data.DATA2, kind);
        }
        resolver.insert(Data.CONTENT_URI, row);
    }

    private void join(long a, long b, int type) {
        ContentValues row = new ContentValues();
        row.put(AggregationExceptions.TYPE, type);
        row.put(AggregationExceptions.RAW_CONTACT_ID1, a);
        row.put(AggregationExceptions.RAW_CONTACT_ID2, b);
        resolver.update(AggregationExceptions.CONTENT_URI, row, null, null);
    }

    private Uri contact(long raw) {
        String id = row(ContentUris.withAppendedId(RawContacts.CONTENT_URI, raw), RawContacts.CONTACT_ID);
        return ContentUris.withAppendedId(Contacts.CONTENT_URI, Long.parseLong(id));
    }

    private int count(Uri uri, String selection) {
        try (Cursor c = resolver.query(uri, null, selection, null, null)) {
            return c.getCount();
        }
    }

    private String row(Uri uri, String... columns) {
        String all = rows(uri, columns, null, null);
        return all.substring(1, all.length() - 1);
    }

    private String rows(Uri uri, String[] columns, String selection, String order) {
        ArrayList<String> out = new ArrayList<>();
        try (Cursor c = resolver.query(uri, columns, selection, null, order)) {
            while (c.moveToNext()) {
                StringBuilder one = new StringBuilder(String.valueOf(c.getString(0)));
                for (int i = 1; i < columns.length; i++) {
                    one.append('/').append(c.getString(i));
                }
                out.add(one.toString());
            }
        }
        return out.toString();
    }

    private static String size(InputStream in) {
        Bitmap b = BitmapFactory.decodeStream(in);
        return b.getWidth() + "x" + b.getHeight();
    }

    private static void say(String text) {
        Log.i("People", text);
    }
}
