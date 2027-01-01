package com.bareapk.syncs;

import android.accounts.AbstractAccountAuthenticator;
import android.accounts.Account;
import android.accounts.AccountAuthenticatorResponse;
import android.accounts.AccountManager;
import android.app.Service;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;

/** An account type whose service lives in a process of its own. */
public class Accounts extends Service {
    @Override
    public IBinder onBind(Intent intent) {
        return new AbstractAccountAuthenticator(this) {
            @Override
            public Bundle editProperties(AccountAuthenticatorResponse response, String type) {
                return null;
            }

            @Override
            public Bundle addAccount(AccountAuthenticatorResponse response, String type, String token,
                    String[] features, Bundle options) {
                return null;
            }

            @Override
            public Bundle confirmCredentials(AccountAuthenticatorResponse response, Account account, Bundle options) {
                return null;
            }

            @Override
            public Bundle getAuthToken(AccountAuthenticatorResponse response, Account account, String type,
                    Bundle options) {
                return null;
            }

            @Override
            public String getAuthTokenLabel(String type) {
                return null;
            }

            @Override
            public Bundle updateCredentials(AccountAuthenticatorResponse response, Account account, String type,
                    Bundle options) {
                return null;
            }

            @Override
            public Bundle hasFeatures(AccountAuthenticatorResponse response, Account account, String[] features) {
                Syncs.say("asked for " + features[0]);
                Bundle result = new Bundle();
                result.putBoolean(AccountManager.KEY_BOOLEAN_RESULT, account.name.equals(features[0]));
                return result;
            }
        }.getIBinder();
    }
}
