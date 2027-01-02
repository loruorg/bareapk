package com.bareapk.place;

import android.app.Activity;
import android.location.GnssMeasurementsEvent;
import android.location.GnssNavigationMessage;
import android.location.GnssStatus;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.location.OnNmeaMessageListener;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import java.util.Arrays;
import java.util.Locale;
import java.util.Set;
import java.util.TreeSet;

/** Follows the position that a controller sets. */
public class Place extends Activity {
    private final String[] news = new String[4];
    private boolean told;
    private LocationManager manager;

    private static void log(String text) {
        Log.i("Place", text);
    }

    /** Each listener hears of the first position through a binder of its own, so they can come in any order. */
    private void first(int place, String text) {
        if (told) {
            log(text);
            return;
        }
        news[place] = text;
        if (!Arrays.asList(news).contains(null)) {
            told = true;
            for (String line : news) log(line);
        }
    }

    private static String text(Location at) {
        return at == null ? "nowhere" : String.format(Locale.ROOT, "%s %.4f %.4f %.1f %.1f", at.getProvider(),
                at.getLatitude(), at.getLongitude(), at.getAltitude(), at.getAccuracy());
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        manager = getSystemService(LocationManager.class);
        log("on " + manager.isLocationEnabled() + " " + manager.isProviderEnabled("gps") + " "
                + manager.getAllProviders().contains("gps"));
        log("last " + text(manager.getLastKnownLocation("gps")));
        try {
            manager.getLastKnownLocation("moon");
            log("moon");
        } catch (IllegalArgumentException e) {
            log("moon " + e.getMessage());
        }
        log("raw data " + manager.registerGnssMeasurementsCallback(getMainExecutor(), new GnssMeasurementsEvent.Callback() {})
                + " " + manager.registerGnssNavigationMessageCallback(getMainExecutor(), new GnssNavigationMessage.Callback() {})
                + " " + manager.getGnssAntennaInfos());
        manager.registerGnssStatusCallback(getMainExecutor(), new GnssStatus.Callback() {
            private boolean seen;

            @Override
            public void onStarted() {
                log("receiver on");
            }

            @Override
            public void onStopped() {
                log("receiver off");
            }

            @Override
            public void onFirstFix(int millis) {
                first(1, "fix");
            }

            @Override
            public void onSatelliteStatusChanged(GnssStatus status) {
                if (!seen) {
                    first(2, "satellites " + (status.getSatelliteCount() > 3) + " " + status.usedInFix(0));
                }
                seen = true;
            }
        });
        manager.addNmeaListener(getMainExecutor(), new OnNmeaMessageListener() {
            @Override
            public void onNmeaMessage(String text, long time) {
                if (text.startsWith("$GPGGA")) {
                    first(3, "receiver says "
                            + text.trim().replaceFirst("\\d{6}\\.\\d\\d", "now").replaceFirst("\\*.*", ""));
                    manager.removeNmeaListener(this);
                }
            }
        });
        LocationListener listener = new LocationListener() {
            private int count;

            @Override
            public void onLocationChanged(Location at) {
                String line = "at " + text(at) + " " + (System.currentTimeMillis() - at.getTime() < 10_000);
                if (++count == 1) {
                    first(0, line);
                } else {
                    log(line);
                }
                if (count == 2) {
                    manager.removeUpdates(this);
                    log("last " + text(manager.getLastKnownLocation("network")));
                    fromTwo();
                }
            }
        };
        // The second position is 2 km away, and the one between them is too near.
        manager.requestLocationUpdates("gps", 0, 100, listener, Looper.getMainLooper());
        // The first news of the receiver comes from another process, and before this.
        new Handler(Looper.getMainLooper()).postDelayed(() -> log("ready"), 200);
    }

    /** One listener for two providers hears of both, as most maps ask for it. */
    private void fromTwo() {
        Set<String> heard = new TreeSet<>();
        LocationListener listener = new LocationListener() {
            @Override
            public void onLocationChanged(Location at) {
                if (heard.add(at.getProvider()) && heard.size() == 2) {
                    manager.removeUpdates(this);
                    log("one listener hears " + heard);
                }
            }
        };
        manager.requestLocationUpdates("gps", 0, 0, listener, Looper.getMainLooper());
        manager.requestLocationUpdates("network", 0, 0, listener, Looper.getMainLooper());
    }
}
