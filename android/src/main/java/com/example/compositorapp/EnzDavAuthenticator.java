package com.example.compositorapp;

import android.accounts.AbstractAccountAuthenticator;
import android.accounts.Account;
import android.accounts.AccountAuthenticatorResponse;
import android.accounts.AccountManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;

/**
 * The account type synced contacts and calendars belong to (org.enzim.dav, EnzDav). Accounts are
 * added and removed by the shell's Settings → Accounts only: there is nothing to sign in to
 * here (the server's password stays in the Linux keyring), so every request is declined.
 */
public final class EnzDavAuthenticator extends Service {
    private Auth auth;

    @Override
    public void onCreate() {
        auth = new Auth(this);
    }

    @Override
    public IBinder onBind(Intent intent) {
        return auth.getIBinder();
    }

    private static final class Auth extends AbstractAccountAuthenticator {
        Auth(Context c) {
            super(c);
        }

        private static Bundle no() {
            Bundle b = new Bundle();
            b.putInt(AccountManager.KEY_ERROR_CODE, AccountManager.ERROR_CODE_UNSUPPORTED_OPERATION);
            b.putString(AccountManager.KEY_ERROR_MESSAGE, "Accounts are managed in enzimOS Settings");
            return b;
        }

        @Override
        public Bundle editProperties(AccountAuthenticatorResponse r, String type) {
            return no();
        }

        @Override
        public Bundle addAccount(AccountAuthenticatorResponse r, String type, String token, String[] features, Bundle o) {
            return no();
        }

        @Override
        public Bundle confirmCredentials(AccountAuthenticatorResponse r, Account a, Bundle o) {
            return no();
        }

        @Override
        public Bundle getAuthToken(AccountAuthenticatorResponse r, Account a, String type, Bundle o) {
            return no();
        }

        @Override
        public String getAuthTokenLabel(String type) {
            return null;
        }

        @Override
        public Bundle updateCredentials(AccountAuthenticatorResponse r, Account a, String type, Bundle o) {
            return no();
        }

        @Override
        public Bundle hasFeatures(AccountAuthenticatorResponse r, Account a, String[] features) {
            Bundle b = new Bundle();
            b.putBoolean(AccountManager.KEY_BOOLEAN_RESULT, false);
            return b;
        }
    }
}
