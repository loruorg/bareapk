package com.bareapk.echoes;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;

/** Sends broadcasts that receivers in three processes hear. */
public class Echoes extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        IntentFilter filter = new IntentFilter(Ear.CALL);
        filter.setPriority(5);
        registerReceiver(new Ear("near"), filter, RECEIVER_NOT_EXPORTED);
        registerReceiver(new Ear("near") {
            @Override public void onReceive(Context context, Intent intent) {
                super.onReceive(context, intent);
                call("one", () -> call("die", Echoes.this::endFar));
            }
        }, new IntentFilter(Ear.READY), RECEIVER_NOT_EXPORTED);
        startService(new Intent(this, Far.class));
    }

    /** An ordered broadcast. The last receiver gets what all before it have said. */
    private void call(String what, Runnable then) {
        Intent intent = new Intent(Ear.CALL).setPackage(getPackageName()).putExtra("what", what);
        sendOrderedBroadcast(intent, null, new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent result) {
                Ear.say("answer to " + what + ":" + getResultData());
                then.run();
            }
        }, handler, 0, "", null);
    }

    /** What the process of the service has registered goes with it. */
    private void endFar() {
        startService(new Intent(this, Far.class).putExtra("end", true));
        handler.postDelayed(() -> call("two", () -> Ear.say("done")), 1000);
    }
}
