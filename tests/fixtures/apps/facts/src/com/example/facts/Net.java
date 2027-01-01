package com.example.facts;

import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothManager;
import android.content.Context;
import android.content.res.Configuration;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkInfo;
import android.net.wifi.WifiInfo;
import android.net.wifi.WifiManager;
import android.provider.Settings;
import android.telephony.TelephonyManager;
import java.io.IOException;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.stream.Collectors;

/** The network, the SIM card and Bluetooth. */
final class Net {
    private Net() {}

    private static String joined(List<String> all) {
        Collections.sort(all);
        return all.isEmpty() ? "none" : String.join(" ", all);
    }

    /** An address as the old classes have it: one number with the first part at the end. */
    private static String text(int address) {
        return (address & 255) + "." + (address >> 8 & 255) + "." + (address >> 16 & 255) + "." + (address >>> 24);
    }

    private static List<String> ofInterfaces(boolean names) throws SocketException {
        List<String> out = new ArrayList<>();
        for (NetworkInterface one : Collections.list(NetworkInterface.getNetworkInterfaces())) {
            for (InterfaceAddress address : one.getInterfaceAddresses()) {
                if (!one.isLoopback() && address.getAddress() instanceof Inet4Address) {
                    String text = address.getAddress().getHostAddress() + "/" + address.getNetworkPrefixLength();
                    out.add(names ? one.getName() + " " + text : text);
                }
            }
        }
        return out;
    }

    @SuppressWarnings("deprecation")
    static void ask(Table table, Context context) {
        ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
        Network network = manager.getActiveNetwork();
        NetworkCapabilities can = manager.getNetworkCapabilities(network);
        LinkProperties link = manager.getLinkProperties(network);
        NetworkInfo old = manager.getActiveNetworkInfo();

        table.ask("network.kind", "NetworkCapabilities", () -> can == null ? "none"
                : can.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ? "wifi"
                : can.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ? "mobile"
                : can.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) ? "ethernet" : "other");
        table.ask("network.kind", "NetworkInfo", () -> old == null ? "none" : old.getTypeName().toLowerCase(Locale.ROOT));
        table.ask("network.is_metered", "ConnectivityManager", manager::isActiveNetworkMetered);
        table.ask("network.is_metered", "NetworkCapabilities", () ->
                can == null ? null : !can.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED));
        table.ask("network.is_vpn", "NetworkCapabilities", () ->
                can == null ? null : can.hasTransport(NetworkCapabilities.TRANSPORT_VPN));
        table.ask("network.is_vpn", "interfaces", () -> Collections.list(NetworkInterface.getNetworkInterfaces()).stream()
                .anyMatch(one -> one.getName().matches("(tun|ppp|wg).*")));
        table.ask("network.is_airplane", "Settings.Global", () ->
                Settings.Global.getInt(context.getContentResolver(), "airplane_mode_on", 0) != 0);

        String addresses = "network.addresses";
        if (link != null) {
            table.ask(addresses, "LinkProperties", () -> joined(link.getLinkAddresses().stream()
                    .filter(a -> a.getAddress() instanceof Inet4Address).map(LinkAddress::toString).collect(Collectors.toList())));
            table.ask("network.interface", "LinkProperties", link::getInterfaceName);
            table.ask("network.gateway", "LinkProperties", () -> link.getRoutes().stream()
                    .filter(r -> r.isDefaultRoute() && r.getGateway() instanceof Inet4Address && r.hasGateway())
                    .map(r -> r.getGateway().getHostAddress()).findFirst().orElse(null));
            table.ask("network.dns", "LinkProperties", () -> joined(link.getDnsServers().stream()
                    .filter(a -> a instanceof Inet4Address).map(InetAddress::getHostAddress).collect(Collectors.toList())));
        }
        table.ask(addresses, "NetworkInterface", () -> joined(ofInterfaces(false)));
        table.ask(addresses, "getifaddrs", () -> {
            String all = Machine.addresses();
            List<String> out = new ArrayList<>();
            for (String line : all == null ? new String[0] : all.split("\n")) {
                out.add(line.split(" ")[1]);
            }
            return joined(out);
        });
        table.ask("network.interface", "NetworkInterface", () -> {
            List<String> all = ofInterfaces(true);
            return all.isEmpty() ? null : all.get(0).split(" ")[0];
        });
        table.ask("network.gateway", "/proc/net/route", Net::route);
        wifi(table, context, can);
        sim(table, context);
        bluetooth(table, context);
    }

    private static String route() throws IOException {
        for (String line : Ways.file("/proc/net/route").split("\n")) {
            String[] parts = line.split("\\s+");
            if (parts.length > 2 && parts[1].equals("00000000") && !parts[2].equals("00000000")) {
                return text((int) Long.parseLong(parts[2], 16));
            }
        }
        return null;
    }

    @SuppressWarnings("deprecation")
    private static void wifi(Table table, Context context, NetworkCapabilities can) {
        WifiManager manager = context.getSystemService(WifiManager.class);
        WifiInfo info = manager.getConnectionInfo();
        table.ask("network.wifi.is_on", "WifiManager", manager::isWifiEnabled);
        boolean isWifi = can != null && can.hasTransport(NetworkCapabilities.TRANSPORT_WIFI);
        if (!isWifi) {
            return;
        }
        WifiInfo own = can.getTransportInfo() instanceof WifiInfo ? (WifiInfo) can.getTransportInfo() : null;
        WifiInfo[] all = {info, own};
        String[] ways = {"WifiManager", "NetworkCapabilities"};
        for (int i = 0; i < all.length; i++) {
            WifiInfo one = all[i];
            if (one == null) {
                continue;
            }
            // Without a listener that asks for the place, a phone hides the name here.
            if (one == info) {
                table.ask("network.wifi.ssid", ways[i], one::getSSID);
                table.ask("network.wifi.bssid", ways[i], one::getBSSID);
            }
            table.ask("network.wifi.mac_address", ways[i], one::getMacAddress);
            table.ask("network.wifi.frequency_mhz", ways[i], one::getFrequency);
            table.ask("network.wifi.rssi_dbm", ways[i], one::getRssi);
            table.ask("network.wifi.link_mbps", ways[i], one::getLinkSpeed);
            table.ask("network.wifi.standard", ways[i], one::getWifiStandard);
        }
        table.ask("network.wifi.rssi_dbm", "getSignalStrength", can::getSignalStrength);
        table.ask("network.address.first", "WifiInfo", () -> text(info.getIpAddress()));
        table.ask("network.address.first", "DhcpInfo", () -> text(manager.getDhcpInfo().ipAddress));
        table.ask("network.address.first", "NetworkInterface", () -> ofInterfaces(false).get(0).split("/")[0]);
        table.ask("network.gateway", "DhcpInfo", () -> text(manager.getDhcpInfo().gateway));
    }

    private static void sim(Table table, Context context) {
        TelephonyManager manager = context.getSystemService(TelephonyManager.class);
        Configuration own = context.getResources().getConfiguration();
        String operator = manager.getSimOperator();
        table.ask("sim.state", "TelephonyManager", () -> new String[] {"UNKNOWN", "ABSENT", "PIN_REQUIRED", "PUK_REQUIRED",
            "NETWORK_LOCKED", "READY"}[manager.getSimState()]);
        // The property says `LOADED` when the phone has read the card, and the other way `READY`.
        Ways.ofFirstSlot(table, "sim.property", "gsm.sim.state");
        table.ask("sim.property", "TelephonyManager", () -> manager.getSimState() == TelephonyManager.SIM_STATE_READY ? "LOADED"
                : manager.getSimState() == TelephonyManager.SIM_STATE_ABSENT ? "ABSENT" : null);
        table.ask("sim.operator", "TelephonyManager", () -> operator.isEmpty() ? null : operator);
        Ways.ofFirstSlot(table, "sim.operator", "gsm.sim.operator.numeric");
        table.ask("sim.operator", "Configuration", () -> own.mcc == 0 ? null
                : String.format(Locale.ROOT, operator.length() == 6 ? "%03d%03d" : "%03d%02d", own.mcc, own.mnc == 0xffff ? 0 : own.mnc));
        table.ask("sim.operator", "AConfiguration", () -> {
            String mcc = Machine.configuration(context.getAssets(), 3);
            String mnc = Machine.configuration(context.getAssets(), 4);
            return mcc.equals("0") ? null : String.format(Locale.ROOT, operator.length() == 6 ? "%03d%03d" : "%03d%02d",
                    Integer.parseInt(mcc), mnc.equals("65535") ? 0 : Integer.parseInt(mnc));
        });
        table.ask("sim.operator_name", "TelephonyManager", () -> empty(manager.getSimOperatorName()));
        Ways.ofFirstSlot(table, "sim.operator_name", "gsm.sim.operator.alpha");
        table.ask("sim.country", "TelephonyManager", () -> empty(manager.getSimCountryIso()));
        Ways.ofFirstSlot(table, "sim.country", "gsm.sim.operator.iso-country");
        table.ask("network.mobile.operator", "TelephonyManager", () -> empty(manager.getNetworkOperator()));
        Ways.ofFirstSlot(table, "network.mobile.operator", "gsm.operator.numeric");
        table.ask("network.mobile.operator_name", "TelephonyManager", () -> empty(manager.getNetworkOperatorName()));
        Ways.ofFirstSlot(table, "network.mobile.operator_name", "gsm.operator.alpha");
        table.ask("network.mobile.country", "TelephonyManager", () -> empty(manager.getNetworkCountryIso()));
        Ways.ofFirstSlot(table, "network.mobile.country", "gsm.operator.iso-country");
        table.ask("sim.slots", "TelephonyManager", manager::getActiveModemCount);
        table.ask("sim.phone_type", "TelephonyManager", manager::getPhoneType);
        // Android gives these to no ordinary app.
        table.ask("sim.imei", "TelephonyManager", manager::getImei);
        table.ask("sim.imsi", "TelephonyManager", manager::getSubscriberId);
        table.ask("sim.iccid", "TelephonyManager", manager::getSimSerialNumber);
    }

    private static String empty(String value) {
        return value == null || value.isEmpty() ? null : value;
    }

    private static void bluetooth(Table table, Context context) {
        BluetoothManager manager = context.getSystemService(BluetoothManager.class);
        BluetoothAdapter adapter = manager == null ? null : manager.getAdapter();
        if (adapter == null) {
            return;
        }
        table.ask("bluetooth.is_on", "BluetoothAdapter", adapter::isEnabled);
        table.ask("bluetooth.is_on", "Settings.Global", () -> Settings.Global.getInt(context.getContentResolver(), "bluetooth_on") != 0);
        table.ask("bluetooth.address", "BluetoothAdapter", adapter::getAddress);
        table.ask("bluetooth.paired", "BluetoothAdapter", () -> Saved.sorted(adapter.getBondedDevices().stream()
                .map(one -> one.getName() + " " + one.getAddress()).collect(Collectors.toList())));
        table.ask("identity.name", "BluetoothAdapter", adapter::getName);
    }
}
