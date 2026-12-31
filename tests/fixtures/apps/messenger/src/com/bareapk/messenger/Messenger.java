package com.bareapk.messenger;

import android.app.Activity;
import android.app.Service;
import android.app.role.RoleManager;
import android.content.BroadcastReceiver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.IBinder;
import android.provider.Telephony;
import android.util.Log;

/** Asks to be the app for text messages, as each messenger does at its first start. */
public final class Messenger extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        RoleManager roles = getSystemService(RoleManager.class);
        say("roles " + roles.isRoleAvailable(RoleManager.ROLE_SMS) + " " + roles.isRoleAvailable(RoleManager.ROLE_DIALER)
                + ", home " + roles.isRoleHeld(RoleManager.ROLE_HOME));
        state("before");
        startActivityForResult(roles.createRequestRoleIntent(RoleManager.ROLE_SMS), 1);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        state("result " + (result == RESULT_OK));
        ContentValues text = new ContentValues();
        text.put(Telephony.Sms.ADDRESS, "5550100");
        text.put(Telephony.Sms.BODY, "hello");
        say("written " + (getContentResolver().insert(Telephony.Sms.Inbox.CONTENT_URI, text) != null));
        // Who has the role already hears yes at once.
        if (request == 1) {
            RoleManager roles = getSystemService(RoleManager.class);
            startActivityForResult(roles.createRequestRoleIntent(RoleManager.ROLE_SMS), 2);
        }
    }

    private void state(String when) {
        RoleManager roles = getSystemService(RoleManager.class);
        say(when + ": holds it " + roles.isRoleHeld(RoleManager.ROLE_SMS) + ", default "
                + Telephony.Sms.getDefaultSmsPackage(this) + ", may read "
                + (checkSelfPermission("android.permission.READ_SMS") == 0));
    }

    private static void say(String text) {
        Log.i("Messenger", text);
    }

    /** Gets text messages. */
    public static final class Texts extends BroadcastReceiver {
        @Override
        public void onReceive(Context context, Intent intent) {}
    }

    /** Gets messages with pictures. */
    public static final class Pictures extends BroadcastReceiver {
        @Override
        public void onReceive(Context context, Intent intent) {}
    }

    /** Answers a call with a message. */
    public static final class Reply extends Service {
        @Override
        public IBinder onBind(Intent intent) {
            return null;
        }
    }
}
