package com.bareapk.systemtest;

import android.accounts.Account;
import android.accounts.AccountManager;
import android.animation.ValueAnimator;
import android.app.Activity;
import android.app.ActivityManager;
import android.app.LocaleManager;
import android.app.NotificationManager;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Intent;
import android.content.UriPermission;
import android.content.pm.PackageManager;
import android.content.pm.verify.domain.DomainVerificationManager;
import android.content.pm.verify.domain.DomainVerificationUserState;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.media.MediaMetadata;
import android.media.session.MediaController;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.media.RingtoneManager;
import android.net.Uri;
import android.net.VpnService;
import android.os.Bundle;
import android.os.LocaleList;
import android.os.SystemClock;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.provider.Settings;
import android.security.KeyChain;
import android.security.NetworkSecurityPolicy;
import android.util.Log;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.Arrays;

/** Uses the screens and the content that belong to the system of a phone. */
public class Screens extends Activity {
    private MediaSession session;

    private static void log(String text) {
        Log.i("Screens", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        log("ready");
        ActivityManager manager = getSystemService(ActivityManager.class);
        log("memory " + manager.getMemoryClass() + " " + manager.getLargeMemoryClass() + " "
                + (Runtime.getRuntime().maxMemory() >> 20));
        String[] name = {Settings.System.SCREEN_BRIGHTNESS};
        try (Cursor rows = getContentResolver().query(Settings.System.CONTENT_URI, new String[] {"value"}, "name=?", name, null)) {
            log("brightness " + (rows.moveToFirst() ? rows.getString(0) : "none") + ", secure "
                    + written(() -> Settings.Secure.putInt(getContentResolver(), "own_value", 1)) + ", system "
                    + written(() -> Settings.System.putInt(getContentResolver(), name[0], 9)));
        }
        try {
            log("packages " + Device.packages(this));
            log("permissions " + Device.permissions(this));
            log("cameras " + Device.cameras());
            log("browser " + Device.links(this));
            log("refusals " + Device.refusals(this));
            log("sounds " + Device.sounds(this));
            log("operations " + Device.operations(this));
            log("use " + Device.use(this));
            log("libraries " + new java.io.File("/system/lib/libandroid.so").exists() + " "
                    + new java.io.File("/system/lib64/libc.so").exists());
        } catch (PackageManager.NameNotFoundException e) {
            log("not found " + e.getMessage());
        }
        links(getPackageName());
        links("com.example.nobody");
    }

    // An app without the permission for settings may only read them.
    private static String written(Runnable write) {
        try {
            write.run();
            return "written";
        } catch (SecurityException e) {
            return "refused";
        }
    }

    /** The web addresses that an app wants to open. */
    private void links(String name) {
        try {
            DomainVerificationUserState links =
                    getSystemService(DomainVerificationManager.class).getDomainVerificationUserState(name);
            log("links " + links.isLinkHandlingAllowed() + " " + links.getHostToStateMap());
        } catch (PackageManager.NameNotFoundException e) {
            log("no links of " + e.getMessage());
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        try {
            run(intent.getAction());
        } catch (Exception e) {
            log("failed " + Log.getStackTraceString(e));
        }
    }

    private void run(String step) throws Exception {
        switch (step) {
            case "ask":
                log("explain " + shouldShowRequestPermissionRationale("android.permission.CAMERA"));
                requestPermissions(new String[] {"android.permission.CAMERA"}, 7);
                break;
            case "always":
                log("option " + getPackageManager().getBackgroundPermissionOptionLabel());
                requestPermissions(new String[] {"android.permission.ACCESS_BACKGROUND_LOCATION"}, 8);
                break;
            case "second":
                Second.wished = SystemClock.uptimeMillis();
                startActivity(new Intent(this, Second.class));
                break;
            case "open":
                startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("text/*")
                        .addCategory(Intent.CATEGORY_OPENABLE), 1);
                break;
            case "create":
                startActivityForResult(new Intent(Intent.ACTION_CREATE_DOCUMENT).setType("text/plain")
                        .putExtra(Intent.EXTRA_TITLE, "new"), 2);
                break;
            case "tree":
                startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), 3);
                break;
            case "share":
                Intent send = new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, "shared text");
                startActivity(Intent.createChooser(send, "Pick one"));
                break;
            case "settings":
                Intent details = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.parse("package:" + getPackageName()));
                log("resolves " + (details.resolveActivity(getPackageManager()) != null));
                startActivity(details);
                break;
            case "nobody":
                try {
                    startActivity(new Intent("com.example.NOBODY"));
                } catch (android.content.ActivityNotFoundException e) {
                    log("nobody");
                }
                NetworkSecurityPolicy rules = NetworkSecurityPolicy.getInstance();
                log("plain text " + rules.isCleartextTrafficPermitted("plain.test") + " "
                        + rules.isCleartextTrafficPermitted("other.test"));
                break;
            case "media":
                media();
                break;
            case "readers":
                NotificationManager notifications = getSystemService(NotificationManager.class);
                log("readers " + Settings.Secure.getString(getContentResolver(), "enabled_notification_listeners") + " "
                        + notifications.isNotificationListenerAccessGranted(new ComponentName(this, Reader.class)));
                break;
            case "accounts":
                accounts();
                break;
            case "session":
                session();
                break;
            case "keys":
                KeyChain.choosePrivateKeyAlias(this, alias -> log("alias " + alias), null, null, null, -1, null);
                break;
            case "vpn":
                startActivityForResult(VpnService.prepare(this), 9);
                break;
            case "language":
                getSystemService(LocaleManager.class).setApplicationLocales(LocaleList.forLanguageTags("ar"));
                break;
            case "sound":
                startActivityForResult(new Intent(RingtoneManager.ACTION_RINGTONE_PICKER)
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_TYPE, RingtoneManager.TYPE_ALARM), 8);
                break;
            case "speed":
                log("speed " + ValueAnimator.getDurationScale());
                break;
            default:
                log("unknown " + step);
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] names, int[] results) {
        log("asked " + code + " " + names[0] + " " + results[0]);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (data == null) {
            log("result " + request + " " + result);
            return;
        }
        if (request == 8) {
            Uri picked = data.getParcelableExtra(RingtoneManager.EXTRA_RINGTONE_PICKED_URI, Uri.class);
            log("sound " + picked + " " + RingtoneManager.getRingtone(this, picked).getTitle(this));
            return;
        }
        Uri uri = data.getData();
        log("result " + request + " " + result + " " + uri);
        ContentResolver resolver = getContentResolver();
        try {
            if (request == 1) {
                resolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                try (InputStream in = resolver.openInputStream(uri);
                        Cursor row = resolver.query(uri, new String[] {"_display_name", "_size"}, null, null, null)) {
                    row.moveToFirst();
                    log("read " + new String(in.readAllBytes()).trim() + " " + row.getString(0) + " " + row.getLong(1) + " "
                            + resolver.getType(uri));
                }
                for (UriPermission permission : resolver.getPersistedUriPermissions()) {
                    log("keeps " + permission.getUri().getLastPathSegment() + " " + permission.isWritePermission());
                }
            } else if (request == 2) {
                try (OutputStream out = resolver.openOutputStream(uri)) {
                    out.write("written".getBytes());
                }
                log("wrote");
            } else if (request == 3) {
                Uri folder = DocumentsContract.buildDocumentUriUsingTree(uri, DocumentsContract.getTreeDocumentId(uri));
                Uri made = DocumentsContract.createDocument(resolver, folder, "text/plain", "in tree");
                log("made " + DocumentsContract.getDocumentId(made) + " " + DocumentsContract.isDocumentUri(this, made));
                Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(uri, DocumentsContract.getTreeDocumentId(uri));
                try (Cursor rows = resolver.query(children, new String[] {"_display_name"}, null, null, null)) {
                    String[] names = new String[rows.getCount()];
                    while (rows.moveToNext()) {
                        names[rows.getPosition()] = rows.getString(0);
                    }
                    Arrays.sort(names);
                    log("children " + String.join(",", names));
                }
                log("deleted " + DocumentsContract.deleteDocument(resolver, made));
            }
        } catch (IOException e) {
            log("failed " + Log.getStackTraceString(e));
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        getWindow().getDecorView().post(() -> {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            if (clipboard.hasPrimaryClip()) {
                log("clipboard " + clipboard.getPrimaryClip().getItemAt(0).getText());
                clipboard.clearPrimaryClip();
            }
        });
    }

    private void media() throws IOException {
        ContentResolver resolver = getContentResolver();
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, "dot.png");
        values.put(MediaStore.MediaColumns.MIME_TYPE, "image/png");
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, "Pictures/Test");
        values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        Uri collection = MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
        Uri uri = resolver.insert(collection, values);
        try (OutputStream out = resolver.openOutputStream(uri)) {
            Bitmap.createBitmap(3, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, out);
        }
        log("not complete " + count(collection) + " " + count(MediaStore.setIncludePending(collection)));
        values.clear();
        values.put(MediaStore.MediaColumns.IS_PENDING, 0);
        log("updated " + resolver.update(uri, values, null, null));
        String[] columns = {"_display_name", "width", "height", "bucket_display_name", "mime_type", "is_pending", "relative_path"};
        try (Cursor rows = resolver.query(collection, columns, "_size > ?", new String[] {"10"}, "date_added DESC")) {
            while (rows.moveToNext()) {
                StringBuilder text = new StringBuilder("image");
                for (int i = 0; i < columns.length; i++) {
                    text.append(' ').append(rows.getString(i));
                }
                log(text.toString());
            }
        }
        values.clear();
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, "DCIM/Trip");
        resolver.update(uri, values, null, null);
        try (Cursor rows = resolver.query(uri, new String[] {"relative_path", "bucket_display_name", "_data"}, null, null, null)) {
            rows.moveToFirst();
            log("moved to " + rows.getString(0) + " " + rows.getString(1) + " " + (new java.io.File(rows.getString(2)).length() > 10));
        }
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, "Music");
        try {
            resolver.update(uri, values, null, null);
        } catch (IllegalArgumentException e) {
            log("a picture stays out of Music");
        }
        log("type " + resolver.getType(uri) + " deleted " + resolver.delete(uri, null, null));
        try (Cursor rows = resolver.query(collection, null, null, null, null)) {
            log("images " + rows.getCount());
        }
        sound(resolver);
        playlist(resolver);
    }

    /** A playlist with two songs, whose files come later. One of them changes its place. */
    private void playlist(ContentResolver resolver) throws IOException {
        ContentValues values = new ContentValues();
        long[] songs = new long[2];
        for (int i = 0; i < songs.length; i++) {
            values.clear();
            values.put(MediaStore.MediaColumns.DATA, "/storage/emulated/0/Music/song" + i + ".mp3");
            values.put(MediaStore.MediaColumns.TITLE, "Song " + i);
            songs[i] = ContentUris.parseId(resolver.insert(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, values));
        }
        values.clear();
        values.put(MediaStore.Audio.Playlists.NAME, "Mix");
        Uri list = resolver.insert(MediaStore.Audio.Playlists.EXTERNAL_CONTENT_URI, values);
        long id = ContentUris.parseId(list);
        Uri members = MediaStore.Audio.Playlists.Members.getContentUri("external", id);
        for (long song : songs) {
            values.clear();
            values.put(MediaStore.Audio.Playlists.Members.AUDIO_ID, song);
            values.put(MediaStore.Audio.Playlists.Members.PLAY_ORDER, 99);
            resolver.insert(members, values);
        }
        StringBuilder text = new StringBuilder("list " + MediaStore.Audio.Playlists.Members.moveItem(resolver, id, 1, 0));
        try (Cursor rows = resolver.query(list, new String[] {"name", "_display_name"}, null, null, null)) {
            rows.moveToFirst();
            text.append(' ').append(rows.getString(0)).append(' ').append(rows.getString(1));
        }
        try (Cursor rows = resolver.query(members, new String[] {"title", "play_order"}, null, null, "play_order")) {
            while (rows.moveToNext()) {
                text.append(", ").append(rows.getString(0)).append(" at ").append(rows.getInt(1));
            }
        }
        log(text.toString());
        byte[] file = Files.readAllBytes(Paths.get("/storage/emulated/0/Music/Mix.m3u"));
        log("list file " + new String(file, StandardCharsets.UTF_8).replace('\n', '|'));
        String[] first = {Long.toString(songs[0])};
        log("list removed " + resolver.delete(members, "audio_id = ?", first) + " " + count(members) + " "
                + resolver.delete(list, null, null) + " " + count(members));
        for (long song : songs) {
            resolver.delete(ContentUris.withAppendedId(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, song), null, null);
        }
    }

    private int count(Uri uri) {
        try (Cursor rows = getContentResolver().query(uri, null, null, null, null)) {
            return rows.getCount();
        }
    }

    // One second of silence, whose length only the file knows.
    private void sound(ContentResolver resolver) throws IOException {
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, "quiet.wav");
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, "Music/Silence");
        Uri uri = resolver.insert(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, values);
        java.nio.ByteBuffer wave = java.nio.ByteBuffer.allocate(44 + 16000).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        wave.put("RIFF".getBytes()).putInt(36 + 16000).put("WAVEfmt ".getBytes()).putInt(16).putShort((short) 1)
                .putShort((short) 1).putInt(8000).putInt(16000).putShort((short) 2).putShort((short) 16)
                .put("data".getBytes()).putInt(16000);
        try (OutputStream out = resolver.openOutputStream(uri)) {
            out.write(wave.array());
        }
        String[] columns = {"title", "duration", "album", "artist", "is_music"};
        try (Cursor rows = resolver.query(uri, columns, null, null, null)) {
            rows.moveToFirst();
            log("sound " + rows.getString(0) + " " + rows.getInt(1) + " " + rows.getString(2) + " " + rows.getString(3) + " "
                    + rows.getInt(4));
        }
        log("albums " + count(MediaStore.Audio.Albums.EXTERNAL_CONTENT_URI) + " deleted " + resolver.delete(uri, null, null));
    }

    private void accounts() {
        AccountManager manager = AccountManager.get(this);
        Account account = new Account("me", "com.bareapk.systemtest");
        Bundle data = new Bundle();
        data.putString("server", "a.b");
        log("added " + manager.addAccountExplicitly(account, "secret", data) + " "
                + manager.addAccountExplicitly(account, "secret", null));
        manager.setAuthToken(account, "full", "t1");
        manager.setUserData(account, "server", manager.getUserData(account, "server") + "/x");
        log("accounts " + manager.getAccounts().length + " " + manager.getPassword(account) + " "
                + manager.getUserData(account, "server") + " " + manager.peekAuthToken(account, "full"));
        log("removed " + manager.removeAccountExplicitly(account) + " " + manager.getAccountsByType("com.bareapk.systemtest").length);
    }

    private void session() {
        session = new MediaSession(this, "player");
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPause() {
                log("onPause");
                session.setPlaybackState(new PlaybackState.Builder().setState(PlaybackState.STATE_PAUSED, 5, 0).build());
            }
        });
        MediaController controller = new MediaController(this, session.getSessionToken());
        controller.registerCallback(new MediaController.Callback() {
            @Override
            public void onMetadataChanged(MediaMetadata metadata) {
                log("metadata " + metadata.getString(MediaMetadata.METADATA_KEY_TITLE));
                controller.getTransportControls().pause();
            }

            @Override
            public void onPlaybackStateChanged(PlaybackState state) {
                log("state " + state.getState() + " " + controller.getPlaybackState().getPosition());
                session.release();
            }

            @Override
            public void onSessionDestroyed() {
                log("destroyed");
            }
        });
        session.setActive(true);
        session.setMetadata(new MediaMetadata.Builder().putString(MediaMetadata.METADATA_KEY_TITLE, "Song").build());
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        if (configuration.fontScale != 1) {
            log("texts " + configuration.fontScale);
            return;
        }
        log("language " + configuration.getLocales().toLanguageTags() + " " + configuration.getLayoutDirection() + " "
                + getSystemService(LocaleManager.class).getApplicationLocales().toLanguageTags());
    }
}
