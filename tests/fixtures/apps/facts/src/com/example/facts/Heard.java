package com.example.facts;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.database.ContentObserver;
import android.location.LocationListener;
import android.location.LocationManager;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.telephony.ServiceState;
import android.telephony.SignalStrength;
import android.telephony.TelephonyCallback;
import android.telephony.TelephonyManager;
import android.util.Log;
import java.util.Locale;
import java.util.function.Consumer;

/** Hears of each change of the phone as an app does, and writes it into the log. */
final class Heard {
    private static final String[] BROADCASTS = {
        Intent.ACTION_BATTERY_CHANGED, Intent.ACTION_BATTERY_LOW, Intent.ACTION_BATTERY_OKAY, Intent.ACTION_POWER_CONNECTED,
        Intent.ACTION_POWER_DISCONNECTED, Intent.ACTION_TIMEZONE_CHANGED, Intent.ACTION_TIME_CHANGED, Intent.ACTION_LOCALE_CHANGED,
        Intent.ACTION_AIRPLANE_MODE_CHANGED, "android.os.action.POWER_SAVE_MODE_CHANGED", "android.net.conn.CONNECTIVITY_CHANGE",
        "android.net.wifi.STATE_CHANGE", "android.net.wifi.RSSI_CHANGED", "android.intent.action.SIM_STATE_CHANGED",
        LocationManager.PROVIDERS_CHANGED_ACTION, LocationManager.MODE_CHANGED_ACTION,
    };

    private Heard() {}

    private static void say(String what) {
        Log.i(Facts.TAG, "heard " + what);
    }

    static void listen(Activity activity) {
        broadcasts(activity);
        network(activity);
        settings(activity, uri -> say("setting " + uri.getPath()));
        LocationManager places = activity.getSystemService(LocationManager.class);
        LocationListener listener = at -> say(String.format(Locale.ROOT, "place %s %.4f %.4f", at.getProvider(), at.getLatitude(), at.getLongitude()));
        for (String provider : places.getAllProviders()) {
            if (!provider.equals(LocationManager.PASSIVE_PROVIDER)) {
                places.requestLocationUpdates(provider, 0, 0, listener, Looper.getMainLooper());
            }
        }
        activity.getSystemService(TelephonyManager.class).registerTelephonyCallback(activity.getMainExecutor(), new OfTelephone());
    }

    private static void broadcasts(Context context) {
        IntentFilter filter = new IntentFilter();
        for (String action : BROADCASTS) {
            filter.addAction(action);
        }
        context.registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context own, Intent intent) {
                String more = intent.hasExtra(BatteryManager.EXTRA_LEVEL) && intent.hasExtra(BatteryManager.EXTRA_PLUGGED)
                        ? " " + intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) + " plugged " + intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, -1) : "";
                // The same broadcast says that the phone writes the time in another way.
                more += intent.hasExtra("android.intent.extra.TIME_PREF_24_HOUR_FORMAT") ? " of 24 hours" : "";
                // The first ones are not news: a phone repeats them for each new receiver.
                say((isInitialStickyBroadcast() ? "at once " : "broadcast ") + intent.getAction() + more);
            }
        }, filter, Context.RECEIVER_EXPORTED);
    }

    private static void network(Context context) {
        context.getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                say("network is there");
            }

            @Override
            public void onLost(Network network) {
                say("network is gone");
            }

            @Override
            public void onCapabilitiesChanged(Network network, NetworkCapabilities can) {
                say("network wifi " + can.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) + " mobile "
                        + can.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR));
            }

            @Override
            public void onLinkPropertiesChanged(Network network, LinkProperties link) {
                say("network addresses " + link.getLinkAddresses());
            }
        });
    }

    private static void settings(Context context, Consumer<Uri> heard) {
        ContentObserver observer = new ContentObserver(new Handler(Looper.getMainLooper())) {
            @Override
            public void onChange(boolean isOwn, Uri uri) {
                heard.accept(uri);
            }
        };
        for (Uri table : new Uri[] {Settings.Global.CONTENT_URI, Settings.Secure.CONTENT_URI, Settings.System.CONTENT_URI}) {
            context.getContentResolver().registerContentObserver(table, true, observer);
        }
    }

    private static final class OfTelephone extends TelephonyCallback
            implements TelephonyCallback.ServiceStateListener, TelephonyCallback.SignalStrengthsListener {
        @Override
        public void onServiceStateChanged(ServiceState state) {
            say("telephone " + state.getOperatorNumeric() + " " + state.getOperatorAlphaLong());
        }

        @Override
        public void onSignalStrengthsChanged(SignalStrength strength) {
            say("telephone signal " + strength.getLevel());
        }
    }
}
