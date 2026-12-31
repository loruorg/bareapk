package com.bareapk.gallery;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.ContentProviderOperation;
import android.content.ContentProviderResult;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Intent;
import android.content.IntentSender;
import android.database.ContentObserver;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Bundle;
import android.provider.MediaStore;
import android.provider.MediaStore.Images;
import android.provider.MediaStore.MediaColumns;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Changes pictures in the shared storage, as a gallery and an editor for pictures do. */
public final class Gallery extends Activity {
    private static final Uri IMAGES = Images.Media.EXTERNAL_CONTENT_URI;
    private static final File STORAGE = new File("/storage/emulated/0");

    private ContentResolver resolver;
    private Uri photo;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        resolver = getContentResolver();
        try {
            watch();
            pending();
            types();
            places();
            batch();
            small();
            ask();
        } catch (IOException | IntentSender.SendIntentException | InterruptedException
                | android.os.RemoteException | android.content.OperationApplicationException e) {
            say("failed " + e);
        }
    }

    /** A cursor tells who watches it that a new picture is there. */
    private void watch() throws InterruptedException {
        CountDownLatch heard = new CountDownLatch(1);
        ContentObserver observer = new ContentObserver(null) {
            @Override
            public void onChange(boolean own) {
                heard.countDown();
            }
        };
        try (Cursor rows = resolver.query(IMAGES, null, null, null, null)) {
            rows.registerContentObserver(observer);
            photo = resolver.insert(IMAGES, values("photo.png"));
            say("cursor heard " + heard.await(5, TimeUnit.SECONDS));
            rows.unregisterContentObserver(observer);
        }
    }

    /** The app says what its picture is until it is complete. Then the file says it. */
    private void pending() throws IOException {
        try (OutputStream out = resolver.openOutputStream(photo)) {
            draw(out);
        }
        String before = value(photo, "height");
        int titled = set(photo, "title", "Mine");
        int done = set(photo, "is_pending", 0);
        say("pending: height " + before + " then " + value(photo, "height") + ", " + titled + " " + done);
        say("complete: height " + set(photo, "height", 48) + " " + value(photo, "height") + ", added "
                + set(photo, "date_added", 7) + ", place " + set(photo, "latitude", 5) + " " + value(photo, "latitude"));
        String lasting = resolver.canonicalize(photo).toString();
        say("lasting " + lasting.endsWith("?canonical=1") + " "
                + photo.equals(resolver.uncanonicalize(Uri.parse(lasting))));
    }

    private void types() {
        Uri uri = resolver.insert(IMAGES, values("other.png"));
        Uri file = MediaStore.Files.getContentUri("external", ContentUris.parseId(uri));
        say("type " + set(uri, "mime_type", "image/webp") + " " + value(uri, "_display_name"));
        int count = set(uri, "media_type", 0);
        say("no image " + count + " " + value(uri, "_id") + " " + value(file, "media_type"));
        String path = STORAGE + "/DCIM/moved.jpg";
        say("moved " + set(file, "_data", path) + " " + value(file, "relative_path") + " " + value(file, "mime_type") + " "
                + value(uri, "_display_name") + " " + new File(path).exists());
        try {
            set(file, "_data", "/data/system/other.jpg");
        } catch (IllegalArgumentException e) {
            say("outside " + e.getMessage());
        }
        say("deleted " + resolver.delete(file, null, null) + " " + new File(path).exists());
    }

    /** Folders that are not usual for pictures. */
    private void places() throws IOException {
        File own = new File(getExternalMediaDirs()[0], "own.png");
        draw(new FileOutputStream(own));
        String[] name = {"own.png"};
        try (Cursor rows = resolver.query(IMAGES, null, "_display_name = ?", name, null)) {
            say("own folder " + rows.getCount());
        }
        File alarms = new File(STORAGE, "Alarms");
        File odd = new File(alarms, "odd.png");
        say("folder " + (alarms.isDirectory() || alarms.mkdirs()));
        draw(new FileOutputStream(odd));
        Uri near = resolver.call(MediaStore.AUTHORITY, "scan_file", odd.getAbsolutePath(), null)
                .getParcelable(Intent.EXTRA_STREAM, Uri.class);
        say("scanned " + near.toString().contains("/images/media/"));
        try {
            say("document " + MediaStore.getDocumentUri(this, near));
        } catch (SecurityException e) {
            say("no document " + e.getMessage());
        }
        ContentValues values = values("edited.png");
        values.put(MediaColumns.RELATIVE_PATH, "Alarms/");
        try {
            resolver.insert(IMAGES, values, null);
        } catch (IllegalArgumentException e) {
            say("alone " + e.getMessage());
        }
        Bundle beside = new Bundle();
        beside.putParcelable(MediaStore.QUERY_ARG_RELATED_URI, near);
        Uri edited = resolver.insert(IMAGES, values, beside);
        say("beside " + value(edited, "relative_path"));
        say("cleared " + resolver.delete(edited, null, null) + " " + resolver.delete(near, null, null) + " "
                + own.delete());
    }

    /** All parts of a batch are one change. */
    private void batch() throws android.os.RemoteException, android.content.OperationApplicationException {
        ArrayList<ContentProviderOperation> steps = new ArrayList<>();
        for (int i = 0; i < 2; i++) {
            steps.add(ContentProviderOperation.newInsert(IMAGES).withValues(values("batch" + i + ".png")).build());
        }
        ContentProviderResult[] done = resolver.applyBatch(MediaStore.AUTHORITY, steps);
        String first = value(done[0].uri, "generation_added");
        say("batch " + first.equals(value(done[1].uri, "generation_added")) + " "
                + (Long.parseLong(first) <= MediaStore.getGeneration(this, "external")));
        for (ContentProviderResult one : done) {
            resolver.delete(one.uri, null, null);
        }
    }

    @SuppressWarnings("deprecation")
    private void small() {
        ContentValues values = new ContentValues();
        values.put(Images.Thumbnails.IMAGE_ID, ContentUris.parseId(photo));
        values.put(Images.Thumbnails.KIND, Images.Thumbnails.MINI_KIND);
        values.put(Images.Thumbnails.DATA, STORAGE + "/DCIM/small.jpg");
        Uri uri = resolver.insert(Images.Thumbnails.EXTERNAL_CONTENT_URI, values);
        say("small " + value(uri, "kind") + " " + set(uri, "width", 50) + " " + value(uri, "width") + " "
                + resolver.delete(uri, null, null));
    }

    private void ask() throws IntentSender.SendIntentException {
        say("manages " + MediaStore.canManageMedia(this));
        PendingIntent request = MediaStore.createFavoriteRequest(resolver, List.of(photo), true);
        startIntentSenderForResult(request.getIntentSender(), 1, null, 0, 0, 0);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request < 3) {
            say("answer " + request + " " + (result == RESULT_OK) + ", favorite " + value(photo, "is_favorite"));
        }
        try {
            switch (request) {
                case 1 -> startIntentSenderForResult(
                        MediaStore.createDeleteRequest(resolver, List.of(photo)).getIntentSender(), 2, null, 0, 0, 0);
                case 2 -> {
                    draw(new FileOutputStream(new File(STORAGE, "DCIM/taken.png")));
                    startActivityForResult(new Intent(MediaStore.ACTION_IMAGE_CAPTURE), 3);
                }
                case 3 -> {
                    Bitmap small = data.getParcelableExtra("data", Bitmap.class);
                    say("taken small " + small.getWidth() + " " + small.getHeight());
                    photo = resolver.insert(IMAGES, values("whole.png"));
                    Intent camera = new Intent(MediaStore.ACTION_IMAGE_CAPTURE);
                    startActivityForResult(camera.putExtra(MediaStore.EXTRA_OUTPUT, photo), 4);
                }
                default -> {
                    set(photo, "is_pending", 0);
                    say("taken whole " + value(photo, "width") + " " + value(photo, "height"));
                }
            }
        } catch (IOException | IntentSender.SendIntentException e) {
            say("failed " + e);
        }
    }

    private static ContentValues values(String name) {
        ContentValues values = new ContentValues();
        values.put(MediaColumns.DISPLAY_NAME, name);
        values.put(MediaColumns.MIME_TYPE, "image/png");
        values.put(MediaColumns.HEIGHT, 32);
        values.put(MediaColumns.IS_PENDING, 1);
        return values;
    }

    private int set(Uri uri, String name, Object value) {
        ContentValues values = new ContentValues();
        if (value instanceof Integer) {
            values.put(name, (Integer) value);
        } else {
            values.put(name, (String) value);
        }
        return resolver.update(uri, values, null, null);
    }

    private String value(Uri uri, String name) {
        try (Cursor rows = resolver.query(uri, new String[] {name}, null, null, null)) {
            return rows.moveToFirst() ? rows.getString(0) : "no row";
        }
    }

    private static void draw(OutputStream out) throws IOException {
        Bitmap.createBitmap(3, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, out);
        out.close();
    }

    private static void say(String text) {
        Log.i("Gallery", text);
    }
}
