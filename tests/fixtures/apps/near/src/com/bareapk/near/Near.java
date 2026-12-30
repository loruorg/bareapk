package com.bareapk.near;

import android.app.Activity;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Bundle;
import android.os.Process;
import android.util.Log;
import java.nio.charset.StandardCharsets;

/** Offers a service on the local network, finds it there and takes it back. */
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
        NsdServiceInfo own = new NsdServiceInfo();
        own.setServiceName(name);
        own.setServiceType(TYPE);
        own.setPort(4711);
        own.setAttribute("color", "blue");
        manager.registerService(own, NsdManager.PROTOCOL_DNS_SD, registration);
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
}
