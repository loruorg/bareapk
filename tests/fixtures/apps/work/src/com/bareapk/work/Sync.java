package com.bareapk.work;

import android.accounts.Account;
import android.app.Service;
import android.content.AbstractThreadedSyncAdapter;
import android.content.ContentProviderClient;
import android.content.Intent;
import android.content.SyncResult;
import android.os.Bundle;
import android.os.IBinder;
import android.util.Log;
import java.util.concurrent.CountDownLatch;

/** A sync adapter that says when it runs. */
public class Sync extends Service {
    static volatile CountDownLatch done = new CountDownLatch(1);

    @Override
    public IBinder onBind(Intent intent) {
        return new AbstractThreadedSyncAdapter(this, true) {
            @Override
            public void onPerformSync(Account account, Bundle extras, String authority,
                    ContentProviderClient provider, SyncResult result) {
                Log.i("Work", "sync " + account.name + " " + authority + " " + extras.getString("why")
                        + " " + (provider != null));
                result.stats.numInserts = 1;
                done.countDown();
            }
        }.getSyncAdapterBinder();
    }
}
