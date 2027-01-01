package com.bareapk.asks;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.net.Uri;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.Settings;
import android.util.Log;
import java.util.List;

/** Sends a person to the settings, one page after the other, and says what the person has allowed. */
public final class Asks extends Activity {
    private static final String CHANNEL = "tea";

    /** No question is left. */
    private static final int LAST = 3;

    private int step;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (Intent.ACTION_VIEW.equals(getIntent().getAction())) {
            Log.i("Asks", "the shortcut opens the app again");
            step = LAST;
        }
        Intent open = new Intent(Intent.ACTION_VIEW, null, this, Asks.class);
        ShortcutInfo tea = new ShortcutInfo.Builder(this, "tea").setShortLabel("Make tea").setIntent(open).build();
        getSystemService(ShortcutManager.class).setDynamicShortcuts(List.of(tea));
    }

    private boolean isUnlimited() {
        return getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName());
    }

    private NotificationManager notifications() {
        return getSystemService(NotificationManager.class);
    }

    private boolean hears() {
        return notifications().isNotificationListenerAccessGranted(new ComponentName(this, Hears.class));
    }

    @Override
    protected void onResume() {
        super.onResume();
        switch (step++) {
            case 0:
                Log.i("Asks", "unlimited " + isUnlimited() + " hears " + hears());
                Uri own = Uri.parse("package:" + getPackageName());
                startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, own));
                break;
            case 1:
                Log.i("Asks", "unlimited " + isUnlimited());
                startActivity(new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS));
                break;
            case 2:
                Log.i("Asks", "hears " + hears());
                NotificationChannel channel = new NotificationChannel(CHANNEL, "Tea", NotificationManager.IMPORTANCE_LOW);
                notifications().createNotificationChannel(channel);
                Notification tea = new Notification.Builder(this, CHANNEL).setContentTitle("Tea is ready")
                        .setSmallIcon(android.R.drawable.ic_dialog_info).build();
                notifications().notify(1, tea);
                break;
            default:
                break;
        }
    }
}
