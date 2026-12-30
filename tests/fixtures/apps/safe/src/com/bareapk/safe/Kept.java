package com.bareapk.safe;

import android.app.Activity;
import android.credentials.CreateCredentialException;
import android.credentials.CreateCredentialRequest;
import android.credentials.CreateCredentialResponse;
import android.credentials.CredentialManager;
import android.credentials.CredentialOption;
import android.credentials.GetCredentialException;
import android.credentials.GetCredentialRequest;
import android.credentials.GetCredentialResponse;
import android.os.Bundle;
import android.os.OutcomeReceiver;
import android.util.Log;

/** Asks for a kept password on a device where nothing keeps them. */
final class Kept {
    private static final String KIND = "android.credentials.TYPE_PASSWORD_CREDENTIAL";

    static void ask(Activity activity) {
        CredentialManager manager = activity.getSystemService(CredentialManager.class);
        Bundle none = new Bundle();
        GetCredentialRequest get = new GetCredentialRequest.Builder(none)
                .addCredentialOption(new CredentialOption.Builder(KIND, none, none).build()).build();
        manager.getCredential(activity, get, null, activity.getMainExecutor(),
                new OutcomeReceiver<GetCredentialResponse, GetCredentialException>() {
                    @Override
                    public void onResult(GetCredentialResponse result) {
                        Log.i("Safe", "kept " + result);
                    }

                    @Override
                    public void onError(GetCredentialException error) {
                        Log.i("Safe", "kept " + error.getType() + " " + error.getMessage());
                        keep(activity, manager);
                    }
                });
    }

    private static void keep(Activity activity, CredentialManager manager) {
        CreateCredentialRequest request =
                new CreateCredentialRequest.Builder(KIND, new Bundle(), new Bundle()).build();
        manager.createCredential(activity, request, null, activity.getMainExecutor(),
                new OutcomeReceiver<CreateCredentialResponse, CreateCredentialException>() {
                    @Override
                    public void onResult(CreateCredentialResponse result) {
                        Log.i("Safe", "keep " + result);
                    }

                    @Override
                    public void onError(CreateCredentialException error) {
                        Log.i("Safe", "keep " + error.getType());
                    }
                });
    }
}
