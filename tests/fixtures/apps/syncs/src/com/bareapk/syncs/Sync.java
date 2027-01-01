package com.bareapk.syncs;

import android.accounts.Account;
import android.app.Service;
import android.content.AbstractThreadedSyncAdapter;
import android.content.ContentProviderClient;
import android.content.Intent;
import android.content.SyncResult;
import android.os.Bundle;
import android.os.IBinder;

/** A sync adapter in a process of its own. */
public class Sync extends Service {
    @Override public IBinder onBind(Intent intent) {
        return new AbstractThreadedSyncAdapter(this, true) {
            @Override public void onPerformSync(Account account, Bundle extras, String authority,
                    ContentProviderClient provider, SyncResult result) {
                Syncs.say("sync " + account.name + " " + authority + " " + extras.getString("why") + " " + (provider != null));
                result.stats.numInserts = 1;
            }
        }.getSyncAdapterBinder();
    }
}
