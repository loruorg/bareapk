package com.bareapk.apart;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import java.io.File;

/** Starts a service with machine code in another process. The second time it crashes there. */
public class Apart extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        for (int round = 1; round <= 2; round++) note(round).delete();
        send(1);
    }

    private File note(int round) {
        return new File(getFilesDir(), "round" + round);
    }

    private void send(int round) {
        Code.say("app");
        startService(new Intent(this, Far.class).putExtra("round", round));
        look(round);
    }

    private void look(int round) {
        if (!note(round).exists()) {
            handler.postDelayed(() -> look(round), 50);
        } else if (round == 1) {
            send(2);
        } else {
            // A crash needs a moment.
            handler.postDelayed(() -> Code.say("app after the crash"), 1500);
        }
    }
}
