package com.bareapk.rules;

import android.accounts.AbstractAccountAuthenticator;
import android.accounts.Account;
import android.accounts.AccountAuthenticatorResponse;
import android.accounts.AccountManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;

/** Checks the accounts of this app. Adding one takes two steps, as when another device asks the person. */
public final class Accounts extends Service {
    static final String TYPE = "com.bareapk.rules";

    @Override
    public IBinder onBind(Intent intent) {
        return new Checker(this).getIBinder();
    }

    private static final class Checker extends AbstractAccountAuthenticator {
        private final Context context;

        Checker(Context context) {
            super(context);
            this.context = context;
        }

        @Override
        public Bundle startAddAccountSession(AccountAuthenticatorResponse response, String type, String token,
                String[] features, Bundle options) {
            Bundle session = new Bundle();
            session.putString("name", "ada");
            session.putString("secret", "1234");
            Bundle result = new Bundle();
            result.putBundle(AccountManager.KEY_ACCOUNT_SESSION_BUNDLE, session);
            result.putString(AccountManager.KEY_PASSWORD, "1234");
            return result;
        }

        @Override
        public Bundle finishSession(AccountAuthenticatorResponse response, String type, Bundle session) {
            Account account = new Account(session.getString("name"), type);
            AccountManager.get(context).addAccountExplicitly(account, session.getString("secret"), null);
            Bundle result = new Bundle();
            result.putString(AccountManager.KEY_ACCOUNT_NAME, account.name);
            result.putString(AccountManager.KEY_ACCOUNT_TYPE, account.type);
            return result;
        }

        @Override
        public Bundle addAccount(AccountAuthenticatorResponse response, String type, String token,
                String[] features, Bundle options) {
            Bundle result = new Bundle();
            result.putInt(AccountManager.KEY_ERROR_CODE, AccountManager.ERROR_CODE_UNSUPPORTED_OPERATION);
            result.putString(AccountManager.KEY_ERROR_MESSAGE, "only in two steps");
            return result;
        }

        @Override
        public Bundle editProperties(AccountAuthenticatorResponse response, String type) {
            return null;
        }

        @Override
        public Bundle confirmCredentials(AccountAuthenticatorResponse response, Account account, Bundle options) {
            return null;
        }

        @Override
        public Bundle getAuthToken(AccountAuthenticatorResponse response, Account account, String kind, Bundle options) {
            return null;
        }

        @Override
        public String getAuthTokenLabel(String kind) {
            return null;
        }

        @Override
        public Bundle updateCredentials(AccountAuthenticatorResponse response, Account account, String kind,
                Bundle options) {
            return null;
        }

        @Override
        public Bundle hasFeatures(AccountAuthenticatorResponse response, Account account, String[] features) {
            Bundle result = new Bundle();
            result.putBoolean(AccountManager.KEY_BOOLEAN_RESULT, true);
            return result;
        }
    }
}
