package com.bareapk.near;

import android.app.Activity;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import java.nio.charset.StandardCharsets;

/**
 * Offers a service on the local network, finds it there and takes it back. Then the network goes, and a search that starts
 * without one finds the service when it is there again.
 */
public class Near extends Activity {
    private static final String TYPE = "_bareapktest._tcp";
    private NsdManager manager;
    private String name;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        manager = getSystemService(NsdManager.class);
        // Other computers may run this test at the same time.
        name = "Near. " + Process.myPid() + " " + System.nanoTime();
        offer(registration);
    }

    private void offer(NsdManager.RegistrationListener listener) {
        NsdServiceInfo own = new NsdServiceInfo();
        own.setServiceName(name);
        own.setServiceType(TYPE);
        own.setPort(4711);
        own.setAttribute("color", "blue");
        manager.registerService(own, NsdManager.PROTOCOL_DNS_SD, listener);
    }

    private static void log(String text) {
        Log.i("Near", text);
    }

    private final NsdManager.RegistrationListener registration = new NsdManager.RegistrationListener() {
        @Override
        public void onRegistrationFailed(NsdServiceInfo info, int error) {
            log("registration failed " + error);
        }

        @Override
        public void onUnregistrationFailed(NsdServiceInfo info, int error) {
            log("taking back failed " + error);
        }

        @Override
        public void onServiceRegistered(NsdServiceInfo info) {
            log("registered " + info.getServiceName().equals(name));
            manager.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, discovery);
        }

        @Override
        public void onServiceUnregistered(NsdServiceInfo info) {
            log("taken back");
        }
    };

    private final NsdManager.DiscoveryListener discovery = new NsdManager.DiscoveryListener() {
        @Override
        public void onStartDiscoveryFailed(String type, int error) {
            log("search failed " + error);
        }

        @Override
        public void onStopDiscoveryFailed(String type, int error) {
            log("stop failed " + error);
        }

        @Override
        public void onDiscoveryStarted(String type) {
            log("search " + type);
        }

        @Override
        public void onDiscoveryStopped(String type) {
            log("stopped " + type);
            getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(network);
        }

        @Override
        public void onServiceFound(NsdServiceInfo info) {
            if (info.getServiceName().equals(name)) {
                log("found " + info.getServiceType());
                manager.resolveService(info, new Resolved());
            }
        }

        @Override
        public void onServiceLost(NsdServiceInfo info) {
            if (info.getServiceName().equals(name)) {
                log("lost");
                manager.stopServiceDiscovery(this);
            }
        }
    };

    private final class Resolved implements NsdManager.ResolveListener {
        @Override
        public void onResolveFailed(NsdServiceInfo info, int error) {
            log("resolve failed " + error);
        }

        @Override
        public void onServiceResolved(NsdServiceInfo info) {
            log("resolved " + info.getServiceName().equals(name) + " " + info.getServiceType() + " port "
                    + info.getPort() + " " + (info.getHost() != null) + " "
                    + new String(info.getAttributes().get("color"), StandardCharsets.UTF_8));
            manager.unregisterService(registration);
        }
    }

    private final ConnectivityManager.NetworkCallback network = new ConnectivityManager.NetworkCallback() {
        private boolean wasLost;

        @Override
        public void onAvailable(Network now) {
            log("network");
            if (wasLost) offer(new Again());
        }

        @Override
        public void onLost(Network old) {
            log("no network");
            wasLost = true;
            manager.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, new Waiting());
        }
    };

    private final class Again implements NsdManager.RegistrationListener {
        @Override
        public void onRegistrationFailed(NsdServiceInfo info, int error) {
            log("second registration failed " + error);
        }

        @Override
        public void onUnregistrationFailed(NsdServiceInfo info, int error) {}

        @Override
        public void onServiceRegistered(NsdServiceInfo info) {
            log("registered again");
        }

        @Override
        public void onServiceUnregistered(NsdServiceInfo info) {}
    }

    private final class Waiting implements NsdManager.DiscoveryListener {
        @Override
        public void onStartDiscoveryFailed(String type, int error) {
            log("search without a network failed " + error);
        }

        @Override
        public void onStopDiscoveryFailed(String type, int error) {
            log("second stop failed " + error);
        }

        @Override
        public void onDiscoveryStarted(String type) {
            log("search without a network");
        }

        @Override
        public void onDiscoveryStopped(String type) {
            log("stopped again");
        }

        @Override
        public void onServiceFound(NsdServiceInfo info) {
            if (!info.getServiceName().equals(name)) return;
            log("found again");
            manager.stopServiceDiscovery(this);
        }

        @Override
        public void onServiceLost(NsdServiceInfo info) {}
    }
}
