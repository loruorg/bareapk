package com.bareapk.tilted;

import android.app.Activity;
import android.content.pm.PackageManager;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;

/** Is steered by tilting the device, and tells what its sensors say, in Java and in machine code. */
public class Tilted extends Activity implements SensorEventListener {
    /** So many equal values after the first one are the end of a movement. */
    private static final int STILL = 2;

    private SensorManager manager;
    private String last = "";
    private String told = "";
    private int same;
    private int turning;

    static {
        System.loadLibrary("tilted");
    }

    /** What machine code finds. */
    private static native String ask();

    private static void log(String text) {
        Log.i("Tilted", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        manager = getSystemService(SensorManager.class);
        for (Sensor sensor : manager.getSensorList(Sensor.TYPE_ALL)) {
            log(sensor.getName() + ' ' + sensor.getType() + ' ' + sensor.getStringType() + " from " + sensor.getMinDelay()
                    + " continuous " + (sensor.getReportingMode() == Sensor.REPORTING_MODE_CONTINUOUS));
        }
        log("compass " + manager.getDefaultSensor(Sensor.TYPE_MAGNETIC_FIELD));
        PackageManager packages = getPackageManager();
        log("features " + packages.hasSystemFeature(PackageManager.FEATURE_SENSOR_ACCELEROMETER) + ' '
                + packages.hasSystemFeature(PackageManager.FEATURE_SENSOR_GYROSCOPE) + ' '
                + packages.hasSystemFeature(PackageManager.FEATURE_SENSOR_COMPASS));
        manager.registerListener(this, manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER), SensorManager.SENSOR_DELAY_GAME);
        manager.registerListener(this, manager.getDefaultSensor(Sensor.TYPE_GYROSCOPE), SensorManager.SENSOR_DELAY_GAME);
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        if (event.sensor.getType() == Sensor.TYPE_GYROSCOPE) {
            int way = Math.round(Math.signum(event.values[1]));
            if (way != turning && way != 0) {
                log(way > 0 ? "turns to the right" : "turns to the left");
            }
            turning = way;
            return;
        }
        String now = Math.round(event.values[0]) + " " + Math.round(event.values[1]) + ' ' + Math.round(event.values[2]);
        same = now.equals(last) ? same + 1 : 0;
        last = now;
        if (!told.isEmpty() && (same < STILL || now.equals(told))) {
            return;
        }
        boolean isFirst = told.isEmpty();
        told = now;
        log("holds " + now);
        if (isFirst) {
            // The device turns while the main thread has other work. The whole turn waits for it.
            SystemClock.sleep(300);
        }
        if (now.equals("1 2 3")) {
            manager.unregisterListener(this);
            new Thread(() -> {
                log(ask());
                runOnUiThread(this::finish);
            }).start();
        }
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {}

    @Override
    protected void onDestroy() {
        super.onDestroy();
        log("end");
    }
}
