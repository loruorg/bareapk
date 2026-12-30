package com.bareapk.parts;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public final class Declared extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Say.it("declared receiver " + intent.getStringExtra("text") + " ordered " + isOrderedBroadcast());
        if (isOrderedBroadcast()) {
            setResultData(getResultData() + "+declared");
        }
    }
}
