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
        for (String name : new String[] {"1", "2", "Again"}) note(name).delete();
        send(1);
    }

    private File note(String name) {
        return new File(getFilesDir(), "round" + name);
    }

    private void send(int round) {
        Code.say("app");
        startService(new Intent(this, Far.class).putExtra("round", round));
        look(round == 1 ? "1" : "Again");
    }

    private void look(String name) {
        if (!note(name).exists()) {
            handler.postDelayed(() -> look(name), 50);
        } else if (name.equals("1")) {
            send(2);
        } else {
            Code.say("app after the crash");
        }
    }
}
