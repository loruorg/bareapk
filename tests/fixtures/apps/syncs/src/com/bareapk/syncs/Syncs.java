package com.bareapk.syncs;

import android.accounts.Account;
import android.accounts.AccountManager;
import android.app.Activity;
import android.app.Application;
import android.content.ContentResolver;
import android.os.Bundle;
import android.util.Log;

/** Lets the system use an account and a sync adapter that live in another process. */
public class Syncs extends Activity {
    private static final String AUTHORITY = "com.bareapk.syncs.data";

    static void say(String text) {
        Log.i("Syncs", text + ", in " + Application.getProcessName().replace("com.bareapk.", ""));
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(() -> {
            try {
                run(new Account("me", "com.bareapk.syncs"));
            } catch (Exception e) {
                say("failed " + Log.getStackTraceString(e));
            }
        }).start();
    }

    private void run(Account account) throws Exception {
        AccountManager accounts = AccountManager.get(this);
        say("added " + accounts.addAccountExplicitly(account, "secret", null));
        // The system sets the adapter up for each new account.
        for (int i = 0; i < 1000 && ContentResolver.getIsSyncable(account, AUTHORITY) < 0; i++) {
            Thread.sleep(20);
        }
        say("set up " + ContentResolver.getIsSyncable(account, AUTHORITY));
        say("has me " + accounts.hasFeatures(account, new String[] {"me"}, null, null).getResult());
        for (int round = 1; round <= 2; round++) {
            Bundle extras = new Bundle();
            extras.putString("why", "round " + round);
            extras.putBoolean(ContentResolver.SYNC_EXTRAS_MANUAL, true);
            ContentResolver.requestSync(account, AUTHORITY, extras);
            // It is active from the start of the service to the answer of the adapter.
            for (int i = 0; i < 500 && !ContentResolver.isSyncActive(account, AUTHORITY); i++) {
                Thread.sleep(5);
            }
            while (ContentResolver.isSyncActive(account, AUTHORITY)) {
                Thread.sleep(20);
            }
            say("over " + round);
        }
    }
}
