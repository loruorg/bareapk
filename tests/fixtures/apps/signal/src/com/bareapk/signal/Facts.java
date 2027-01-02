package com.bareapk.signal;

import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothClass;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothProfile;
import android.bluetooth.le.BluetoothLeScanner;
import android.bluetooth.le.ScanCallback;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.location.Location;
import android.location.LocationManager;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.NetworkCapabilities;
import android.net.NetworkInfo;
import android.net.RouteInfo;
import android.net.wifi.ScanResult;
import android.net.wifi.WifiInfo;
import android.net.wifi.WifiManager;
import android.os.BatteryManager;
import android.os.PowerManager;
import android.telephony.CellIdentityLte;
import android.telephony.CellInfo;
import android.telephony.ServiceState;
import android.telephony.SignalStrength;
import android.telephony.SubscriptionInfo;
import android.telephony.SubscriptionManager;
import android.telephony.TelephonyManager;

import java.io.File;
import java.net.NetworkInterface;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.Callable;

/** The values, each from the class that apps use for it. */
@SuppressWarnings("deprecation")
final class Facts {
    static String battery(Context context) {
        Intent now = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        BatteryManager manager = context.getSystemService(BatteryManager.class);
        return now.getIntExtra("level", -1) + "% status " + now.getIntExtra("status", -1) + " plugged "
                + now.getIntExtra("plugged", -1) + " health " + now.getIntExtra("health", -1) + ", "
                + now.getIntExtra("temperature", -1) + " " + now.getIntExtra("voltage", -1) + " "
                + now.getStringExtra("technology") + " cycles " + now.getIntExtra("android.os.extra.CYCLE_COUNT", -1)
                + ", manager " + manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) + " "
                + manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_STATUS) + " " + manager.isCharging() + " current "
                + manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW) + " charge "
                + manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER) + ", saver "
                + context.getSystemService(PowerManager.class).isPowerSaveMode() + ", files "
                + new File("/sys/class/power_supply/battery/capacity").canRead();
    }

    static String place(Context context) {
        LocationManager manager = context.getSystemService(LocationManager.class);
        return answer(() -> {
            Location at = manager.getLastKnownLocation("gps");
            return at == null ? "nowhere" : String.format(Locale.ROOT, "%.4f %.4f %.1f +-%.1f %.1f, speed %.1f %b %.1f",
                    at.getLatitude(), at.getLongitude(), at.getAltitude(), at.getAccuracy(), at.getVerticalAccuracyMeters(),
                    at.getSpeed(), at.hasBearing(), at.getBearing());
        }) + ", on " + manager.isLocationEnabled() + " " + manager.isProviderEnabled("gps") + " of " + manager.getAllProviders();
    }

    static String network(Context context) throws Exception {
        ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
        NetworkInfo old = manager.getActiveNetworkInfo();
        // It waits for an answer of the system with this thread.
        String[] shares = (String[]) ConnectivityManager.class.getMethod("getTetherableBluetoothRegexs").invoke(manager);
        String text = Arrays.toString(shares) + " " + (old == null ? "none" : old.getTypeName() + " " + old.getSubtypeName() + " " + old.isConnected() + " "
                + old.isRoaming()) + ", metered " + manager.isActiveNetworkMetered();
        NetworkCapabilities can = manager.getNetworkCapabilities(manager.getActiveNetwork());
        if (can != null) {
            text += ", transports";
            for (int kind = 0; kind < 8; kind++) {
                text += can.hasTransport(kind) ? " " + kind : "";
            }
            text += " roams " + !can.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_ROAMING) + " vpn "
                    + !can.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) + " signal " + can.getSignalStrength();
        }
        LinkProperties link = manager.getLinkProperties(manager.getActiveNetwork());
        // Without a description, the addresses are those of the computer.
        if (link != null && !link.getDnsServers().isEmpty()) {
            text += ", link " + link.getInterfaceName() + " " + link.getLinkAddresses() + " names " + link.getDnsServers();
            for (RouteInfo way : link.getRoutes()) {
                text += " way " + way.getGateway();
            }
            text += ", interfaces";
            for (NetworkInterface one : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                text += " " + one.getName() + " " + (one.getHardwareAddress() == null);
            }
        }
        return text;
    }

    static String wifi(Context context) {
        WifiManager manager = context.getSystemService(WifiManager.class);
        WifiInfo info = manager.getConnectionInfo();
        StringBuilder out = new StringBuilder("state " + manager.getWifiState() + " " + info.getSSID() + " " + info.getBSSID()
                + " " + info.getMacAddress() + " " + info.getFrequency() + " " + info.getRssi() + " " + info.getLinkSpeed()
                + " standard " + info.getWifiStandard() + " security " + info.getCurrentSecurityType());
        ConnectivityManager networks = context.getSystemService(ConnectivityManager.class);
        NetworkCapabilities can = networks.getNetworkCapabilities(networks.getActiveNetwork());
        if (can != null && can.getTransportInfo() instanceof WifiInfo) {
            out.append(", without the place ").append(((WifiInfo) can.getTransportInfo()).getSSID());
        }
        return out + ", around" + answer(() -> {
            String all = "";
            for (ScanResult one : manager.getScanResults()) {
                all += " " + one.SSID + " " + one.level;
            }
            return all;
        });
    }

    static String phone(Context context) {
        TelephonyManager phone = context.getSystemService(TelephonyManager.class);
        StringBuilder out = new StringBuilder("sim " + phone.getSimState() + " " + phone.getSimOperator() + " "
                + phone.getSimOperatorName() + " " + phone.getSimCountryIso() + ", network " + phone.getNetworkOperator() + " "
                + phone.getNetworkOperatorName() + " " + phone.getNetworkCountryIso() + " " + phone.isNetworkRoaming() + " type "
                + answer(() -> "" + phone.getDataNetworkType()) + " data " + phone.getDataState() + " kind " + phone.getPhoneType());
        out.append(", service ").append(answer(() -> {
            ServiceState service = phone.getServiceState();
            return service == null ? "none" : service.getState() + " " + service.getOperatorNumeric();
        }));
        SignalStrength signal = phone.getSignalStrength();
        out.append(", operator ").append(phone.getSimCarrierId()).append(' ').append(phone.getSimCarrierIdName()).append(' ')
                .append(phone.getCarrierIdFromSimMccMnc());
        out.append(", modems ").append(phone.getActiveModemCount()).append(' ').append(phone.isVoiceCapable()).append(' ')
                .append(phone.isSmsCapable());
        out.append(", signal ").append(signal == null ? "none" : signal.getLevel() + " of "
                + signal.getCellSignalStrengths().size());
        return out + ", cells" + answer(() -> {
            String all = "";
            for (CellInfo one : phone.getAllCellInfo()) {
                all += " " + one.getClass().getSimpleName() + " " + one.isRegistered() + " " + one.getCellSignalStrength().getDbm()
                        + " " + one.getCellIdentity().getOperatorAlphaLong();
                if (one.getCellIdentity() instanceof CellIdentityLte) {
                    all += " " + Arrays.toString(((CellIdentityLte) one.getCellIdentity()).getBands());
                }
            }
            return all;
        });
    }

    static String card(Context context) {
        SubscriptionManager manager = context.getSystemService(SubscriptionManager.class);
        return "default " + SubscriptionManager.getDefaultSubscriptionId() + " of " + manager.getActiveSubscriptionInfoCountMax()
                + ", cards " + answer(() -> {
            List<SubscriptionInfo> cards = manager.getActiveSubscriptionInfoList();
            if (cards == null) {
                return "none";
            }
            String all = "" + cards.size();
            for (SubscriptionInfo one : cards) {
                all += ", " + one.getSimSlotIndex() + " " + one.getDisplayName() + " " + one.getCountryIso() + " "
                        + one.getMccString() + " " + one.getMncString() + " [" + one.getIccId() + "] " + one.getNumber();
            }
            return all;
        });
    }

    /** What only parts of the system may read, and what this app may. */
    static String numbers(Context context) {
        TelephonyManager phone = context.getSystemService(TelephonyManager.class);
        return "modem " + context.getPackageManager().hasSystemFeature("android.hardware.telephony") + ", imei " + answer(phone::getImei) + ", subscriber " + answer(phone::getSubscriberId) + ", card "
                + answer(phone::getSimSerialNumber) + ", line " + answer(phone::getLine1Number) + ", model "
                + answer(phone::getTypeAllocationCode);
    }

    static String bluetooth(Context context) {
        boolean has = context.getPackageManager().hasSystemFeature("android.hardware.bluetooth");
        BluetoothAdapter own = BluetoothAdapter.getDefaultAdapter();
        if (own == null) {
            return has + " none";
        }
        return has + " " + own.isEnabled() + " " + answer(own::getName) + " " + answer(own::getAddress) + ", paired" + answer(() -> {
            String all = "";
            for (BluetoothDevice one : own.getBondedDevices()) {
                BluetoothClass kind = one.getBluetoothClass();
                all += " " + one.getName() + " " + one.getAddress() + " " + one.getBondState() + " " + one.getType() + " "
                        + Integer.toHexString(kind.getDeviceClass()) + " " + one.getAlias();
            }
            return all;
        }) + ", headset " + answer(() -> "" + own.getProfileConnectionState(BluetoothProfile.HEADSET)) + ", scan " + answer(() -> {
            BluetoothLeScanner scanner = own.getBluetoothLeScanner();
            if (scanner == null) {
                return "off";
            }
            ScanCallback nobody = new ScanCallback() {
                @Override
                public void onScanFailed(int error) {
                    Signal.hear("scan failed " + error);
                }
            };
            scanner.startScan(nobody);
            scanner.stopScan(nobody);
            return "runs";
        });
    }

    private static String answer(Callable<String> question) {
        try {
            return question.call();
        } catch (Exception e) {
            return e.getClass().getSimpleName();
        }
    }

    private Facts() {}
}
