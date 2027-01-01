package com.bareapk.work;

import android.accounts.Account;
import android.accounts.AccountManager;
import android.app.Activity;
import android.app.DownloadManager;
import android.app.PendingIntent;
import android.app.SearchManager;
import android.app.SearchableInfo;
import android.app.usage.StorageStats;
import android.app.usage.StorageStatsManager;
import android.content.BroadcastReceiver;
import android.content.ContentProviderOperation;
import android.content.ContentProviderResult;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.PeriodicSync;
import android.content.SyncAdapterType;
import android.database.ContentObserver;
import android.database.Cursor;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.os.Process;
import android.os.storage.StorageManager;
import android.provider.MediaStore;
import android.provider.Settings;
import android.util.Log;
import java.io.DataInputStream;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.Charset;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/** Work that the system does for an app: synchronization, downloads, search. */
public class Work extends Activity {
    private static final String AUTHORITY = "com.bareapk.work.data";

    private final LinkedBlockingQueue<Long> finished = new LinkedBlockingQueue<>();

    private static void log(String text) {
        Log.i("Work", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        SearchManager search = getSystemService(SearchManager.class);
        SearchableInfo info = search.getSearchableInfo(getComponentName());
        log("search " + info.getSearchActivity().getShortClassName() + " " + getString(info.getHintId()));
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                finished.add(intent.getLongExtra(DownloadManager.EXTRA_DOWNLOAD_ID, -1));
            }
        }, new IntentFilter(DownloadManager.ACTION_DOWNLOAD_COMPLETE), Context.RECEIVER_EXPORTED);
        getContentResolver().registerContentObserver(Settings.Global.getUriFor("bareapk_test"), false,
                new ContentObserver(new Handler(Looper.getMainLooper())) {
                    @Override
                    public void onChange(boolean own, Uri uri) {
                        log("setting " + uri + " " + Settings.Global.getString(getContentResolver(), "bareapk_test"));
                    }
                });
        new Thread(() -> {
            try {
                room();
                synchronize();
                download();
                pieces();
            } catch (Exception e) {
                log("failed " + Log.getStackTraceString(e));
            }
        }).start();
    }

    @Override
    protected void onActivityResult(int request, int code, Intent data) {
        super.onActivityResult(request, code, data);
        log("result " + request + " " + code + " " + data.getStringExtra("found"));
    }

    /** Parts of the platform that many apps use and that need no test app of their own. */
    private void pieces() throws Exception {
        boolean open = Charset.availableCharsets().values().stream().allMatch(c -> c != null && c.name() != null);
        log("charsets " + open + " " + Charset.isSupported("windows-1252"));
        StringBuilder sets = new StringBuilder("one in");
        for (String set : new String[] {"GBK", "Big5", "Shift_JIS", "EUC-KR", "EUC-JP"}) {
            byte[] one = "\u4e00".getBytes(set);
            sets.append(' ').append(Integer.toHexString((one[0] & 0xff) << 8 | one[1] & 0xff));
            sets.append(' ').append(new String(one, set).equals("\u4e00"));
        }
        log(sets.toString());

        LocalServerSocket server = new LocalServerSocket("com.bareapk.work.socket");
        new Thread(() -> {
            try (LocalSocket client = server.accept()) {
                byte[] text = new byte[5];
                new DataInputStream(client.getInputStream()).readFully(text);
                client.getOutputStream().write(new String(text, StandardCharsets.US_ASCII).toUpperCase().getBytes());
            } catch (IOException e) {
                log("failed " + e);
            }
        }).start();
        try (LocalSocket socket = new LocalSocket()) {
            socket.connect(new LocalSocketAddress("com.bareapk.work.socket"));
            socket.getOutputStream().write("hello".getBytes(StandardCharsets.US_ASCII));
            log("socket " + new String(socket.getInputStream().readAllBytes(), StandardCharsets.US_ASCII) + " "
                    + (socket.getPeerCredentials().getUid() == Process.myUid()));
        }
        server.close();

        ArrayList<ContentProviderOperation> steps = new ArrayList<>();
        for (int i = 0; i < 2; i++) {
            steps.add(ContentProviderOperation.newInsert(MediaStore.Downloads.EXTERNAL_CONTENT_URI)
                    .withValue(MediaStore.Downloads.DISPLAY_NAME, "batch" + i + ".txt")
                    .withValue(MediaStore.Downloads.MIME_TYPE, "text/plain").build());
        }
        ContentProviderResult[] done = getContentResolver().applyBatch(MediaStore.AUTHORITY, steps);
        log("batch " + done.length + " " + getContentResolver().delete(done[1].uri, null, null));

        PendingIntent pending = PendingIntent.getActivity(this, 0, new Intent(this, Search.class),
                PendingIntent.FLAG_MUTABLE);
        startIntentSenderForResult(pending.getIntentSender(), 7, new Intent().putExtra("query", "cat"), 0, 0, 0);
    }

    private void room() throws Exception {
        StorageStatsManager manager = getSystemService(StorageStatsManager.class);
        long free = manager.getFreeBytes(StorageManager.UUID_DEFAULT);
        StorageStats own = manager.queryStatsForPackage(StorageManager.UUID_DEFAULT, getPackageName(),
                Process.myUserHandle());
        log("room " + (free > 0) + " " + (manager.getTotalBytes(StorageManager.UUID_DEFAULT) >= free) + " "
                + (own.getAppBytes() > 0));
    }

    private void synchronize() throws Exception {
        for (SyncAdapterType type : ContentResolver.getSyncAdapterTypes()) {
            log("adapter " + type.authority + " " + type.accountType + " " + type.isUserVisible());
        }
        Account account = new Account("me", "com.bareapk.work");
        log("added " + AccountManager.get(this).addAccountExplicitly(account, "secret", null));
        // The system sets the adapter up for each new account.
        for (int i = 0; i < 1000 && ContentResolver.getIsSyncable(account, AUTHORITY) < 0; i++) {
            Thread.sleep(20);
        }
        log("set up " + ContentResolver.getIsSyncable(account, AUTHORITY));

        Bundle extras = new Bundle();
        extras.putString("why", "wanted");
        // Without its own switch an account is synchronized only when somebody asks for it by hand.
        ContentResolver.requestSync(account, AUTHORITY, new Bundle(extras));
        extras.putBoolean(ContentResolver.SYNC_EXTRAS_MANUAL, true);
        ContentResolver.requestSync(account, AUTHORITY, extras);
        log("ran " + Sync.done.await(20, TimeUnit.SECONDS));
        while (ContentResolver.isSyncActive(account, AUTHORITY)) {
            Thread.sleep(20);
        }
        log("syncable " + ContentResolver.getIsSyncable(account, AUTHORITY));

        CountDownLatch again = new CountDownLatch(1);
        Sync.done = again;
        ContentResolver.setSyncAutomatically(account, AUTHORITY, true);
        log("ran " + again.await(20, TimeUnit.SECONDS) + " "
                + ContentResolver.getSyncAutomatically(account, AUTHORITY));

        Bundle regular = new Bundle();
        regular.putString("why", "regular");
        ContentResolver.addPeriodicSync(account, AUTHORITY, regular, 3600);
        List<PeriodicSync> periods = ContentResolver.getPeriodicSyncs(account, AUTHORITY);
        log("periods " + periods.size() + " " + periods.get(0).period + " "
                + periods.get(0).extras.getString("why"));
        ContentResolver.removePeriodicSync(account, AUTHORITY, regular);
        log("periods " + ContentResolver.getPeriodicSyncs(account, AUTHORITY).size());

        AccountManager accounts = AccountManager.get(this);
        accounts.addAccountExplicitly(new Account("you", "com.bareapk.work"), null, null);
        String[] features = {"you"};
        Account[] found = accounts.getAccountsByTypeAndFeatures("com.bareapk.work", features, null, null).getResult();
        log("features " + found.length + " " + found[0].name + " "
                + accounts.hasFeatures(account, features, null, null).getResult());
    }

    /** Answers each request with the text `hello`, or with 404. */
    private static void serve(ServerSocket server) {
        while (true) {
            try (Socket socket = server.accept()) {
                InputStream in = socket.getInputStream();
                StringBuilder head = new StringBuilder();
                while (head.indexOf("\r\n\r\n") < 0) {
                    int next = in.read();
                    if (next < 0) {
                        break;
                    }
                    head.append((char) next);
                }
                boolean known = head.indexOf("GET /file") == 0;
                String body = known ? "hello " + (head.indexOf("X-Test: yes") > 0) : "no";
                String answer = "HTTP/1.1 " + (known ? "200 OK" : "404 Not Found")
                        + "\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: " + body.length()
                        + "\r\n\r\n" + body;
                OutputStream out = socket.getOutputStream();
                out.write(answer.getBytes(StandardCharsets.US_ASCII));
                out.flush();
            } catch (Exception e) {
                return;
            }
        }
    }

    private void describe(DownloadManager manager, long id) {
        try (Cursor row = manager.query(new DownloadManager.Query().setFilterById(id))) {
            if (!row.moveToFirst()) {
                log("no row");
                return;
            }
            log("status " + row.getInt(row.getColumnIndexOrThrow(DownloadManager.COLUMN_STATUS)) + " "
                    + row.getInt(row.getColumnIndexOrThrow(DownloadManager.COLUMN_REASON)) + " "
                    + row.getLong(row.getColumnIndexOrThrow(DownloadManager.COLUMN_TOTAL_SIZE_BYTES)) + " "
                    + row.getString(row.getColumnIndexOrThrow(DownloadManager.COLUMN_TITLE)) + " "
                    + row.getString(row.getColumnIndexOrThrow(DownloadManager.COLUMN_MEDIA_TYPE)));
        }
    }

    private void download() throws Exception {
        ServerSocket server = new ServerSocket(0, 5, InetAddress.getByName("127.0.0.1"));
        new Thread(() -> serve(server)).start();
        String base = "http://127.0.0.1:" + server.getLocalPort();
        DownloadManager manager = getSystemService(DownloadManager.class);
        long id = manager.enqueue(new DownloadManager.Request(Uri.parse(base + "/file")).setTitle("A file")
                .addRequestHeader("X-Test", "yes").setDestinationInExternalFilesDir(this, null, "file.txt"));
        log("done " + (finished.poll(20, TimeUnit.SECONDS) == id));
        describe(manager, id);
        try (ParcelFileDescriptor file = manager.openDownloadedFile(id);
                FileInputStream in = new FileInputStream(file.getFileDescriptor())) {
            log("text " + new String(in.readAllBytes(), StandardCharsets.US_ASCII));
        }
        log("type " + manager.getMimeTypeForDownloadedFile(id));
        log("removed " + manager.remove(id) + " " + getExternalFilesDir(null).list().length);
        describe(manager, id);

        long missing = manager.enqueue(new DownloadManager.Request(Uri.parse(base + "/other")).setTitle("None"));
        log("done " + (finished.poll(20, TimeUnit.SECONDS) == missing));
        describe(manager, missing);
        server.close();
    }
}
