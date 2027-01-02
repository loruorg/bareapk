package com.bareapk.signal;

import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.BatteryManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.telephony.CellInfo;
import android.telephony.ServiceState;
import android.telephony.SignalStrength;
import android.telephony.SubscriptionManager;
import android.telephony.TelephonyCallback;
import android.telephony.TelephonyDisplayInfo;
import android.telephony.TelephonyManager;
import android.util.Log;

import java.util.List;
import java.util.Set;
import java.util.TreeSet;

/** What an app sees of the battery, the place, the networks and the SIM card, and which changes it hears. */
public class Signal extends Activity {
    private static final String[] NEWS = {Intent.ACTION_BATTERY_CHANGED, Intent.ACTION_BATTERY_LOW,
            Intent.ACTION_BATTERY_OKAY, Intent.ACTION_POWER_CONNECTED, Intent.ACTION_POWER_DISCONNECTED,
            Intent.ACTION_AIRPLANE_MODE_CHANGED, PowerManager.ACTION_POWER_SAVE_MODE_CHANGED, BatteryManager.ACTION_CHARGING,
            BatteryManager.ACTION_DISCHARGING, LocationManager.MODE_CHANGED_ACTION, ConnectivityManager.CONNECTIVITY_ACTION,
            BluetoothAdapter.ACTION_STATE_CHANGED, BluetoothDevice.ACTION_BOND_STATE_CHANGED,
            "android.net.wifi.SCAN_RESULTS", "android.net.wifi.RSSI_CHANGED", "android.intent.action.SIM_STATE_CHANGED"};

    /** What has happened since the last line, each once. The order of two services is not fixed on a phone either. */
    private static final Set<String> heard = new TreeSet<>();
    private final Handler main = new Handler(Looper.getMainLooper());
    private Location last;
    /** The platform keeps only a weak reference, so a collection would take a listener that nobody else has. */
    private final Listener listener = new Listener();

    static void hear(String news) {
        heard.add(news);
    }

    private static void log(String text) {
        Log.i("Signal", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        IntentFilter filter = new IntentFilter();
        for (String action : NEWS) {
            filter.addAction(action);
        }
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                String action = intent.getAction();
                heard.add(action.substring(action.lastIndexOf('.') + 1).toLowerCase());
            }
        }, filter);
        getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(new Watcher(), main);
        TelephonyManager phone = getSystemService(TelephonyManager.class);
        phone.registerTelephonyCallback(getMainExecutor(), listener);
        getSystemService(SubscriptionManager.class).addOnSubscriptionsChangedListener(getMainExecutor(),
                new SubscriptionManager.OnSubscriptionsChangedListener() {
                    @Override
                    public void onSubscriptionsChanged() {
                        heard.add("cards");
                    }
                });
        getSystemService(LocationManager.class).requestLocationUpdates(LocationManager.GPS_PROVIDER, 1000, 0,
                new LocationListener() {
                    @Override
                    public void onLocationChanged(Location at) {
                        // While its rights change one by one, the app may know only about where it is.
                        if (at.getAccuracy() > 100) {
                            return;
                        }
                        // One comes each second while the app may know the place. Only another place is news.
                        if (last == null || last.distanceTo(at) > 0) {
                            heard.add("position");
                        }
                        last = at;
                    }

                    @Override
                    public void onProviderDisabled(String name) {
                        heard.add("no " + name);
                    }

                    @Override
                    public void onProviderEnabled(String name) {
                        heard.add("has " + name);
                    }
                }, Looper.getMainLooper());
        Work.plan(this);
        sayLater();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        sayLater();
    }

    /** News comes from several services, so the lines wait until nothing new has come for a moment. */
    private void sayLater() {
        int before = heard.size();
        main.postDelayed(() -> {
            if (heard.size() == before) {
                say();
            } else {
                sayLater();
            }
        }, 400);
    }

    private void say() {
        try {
            log("heard " + heard);
            heard.clear();
            log("battery " + Facts.battery(this));
            log("place " + Facts.place(this));
            log("network " + Facts.network(this));
            log("wifi " + Facts.wifi(this));
            log("phone " + Facts.phone(this));
            log("card " + Facts.card(this));
            log("numbers " + Facts.numbers(this));
            log("bluetooth " + Facts.bluetooth(this));
            Work.plan(this);
        } catch (Exception e) {
            Log.w("Signal", "failed: " + e, e);
        }
    }

    private final class Watcher extends ConnectivityManager.NetworkCallback {
        @Override
        public void onAvailable(Network network) {
            heard.add("network");
        }

        @Override
        public void onLost(Network network) {
            heard.add("no network");
        }

        @Override
        public void onCapabilitiesChanged(Network network, NetworkCapabilities now) {
            heard.add("capabilities");
        }

        @Override
        public void onLinkPropertiesChanged(Network network, LinkProperties now) {
            heard.add("link");
        }
    }

    private final class Listener extends TelephonyCallback implements TelephonyCallback.ServiceStateListener,
            TelephonyCallback.SignalStrengthsListener, TelephonyCallback.DisplayInfoListener,
            TelephonyCallback.CellInfoListener {
        @Override
        public void onServiceStateChanged(ServiceState state) {
            heard.add("service");
        }

        @Override
        public void onSignalStrengthsChanged(SignalStrength strength) {
            heard.add("signal");
        }

        @Override
        public void onDisplayInfoChanged(TelephonyDisplayInfo info) {
            heard.add("display");
        }

        @Override
        public void onCellInfoChanged(List<CellInfo> cells) {
            heard.add("cells");
        }
    }
}
