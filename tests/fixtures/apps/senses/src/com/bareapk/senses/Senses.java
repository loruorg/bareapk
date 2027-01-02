package com.bareapk.senses;

import android.app.Activity;
import android.content.pm.PackageManager;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Bundle;
import android.util.Log;

/** Says what the sensors of its phone are and what they feel, in Java and in machine code. */
public class Senses extends Activity implements SensorEventListener {
    private SensorManager manager;
    private boolean moved;

    static {
        System.loadLibrary("senses");
    }

    /** What machine code finds. */
    private static native String ask();

    private static void log(String text) {
        Log.i("Senses", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        manager = getSystemService(SensorManager.class);
        for (Sensor s : manager.getSensorList(Sensor.TYPE_ALL)) {
            log(s.getName() + " by " + s.getVendor() + ' ' + s.getVersion() + ": " + s.getStringType() + ' ' + s.getType() + " mode "
                    + s.getReportingMode() + " wakes " + s.isWakeUpSensor());
        }
        Sensor first = manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
        log("range " + first.getMaximumRange() + " steps " + first.getResolution() + " power " + first.getPower() + " delay "
                + first.getMinDelay() + ' ' + first.getMaxDelay());
        log("gyroscope " + manager.getDefaultSensor(Sensor.TYPE_GYROSCOPE));
        PackageManager packages = getPackageManager();
        log("features " + packages.hasSystemFeature(PackageManager.FEATURE_SENSOR_COMPASS) + ' '
                + packages.hasSystemFeature(PackageManager.FEATURE_SENSOR_GYROSCOPE));
        // Without the permission for movements of a person, an app hears nothing of steps.
        log("steps " + manager.registerListener(this, manager.getDefaultSensor(Sensor.TYPE_STEP_COUNTER), 0));
        manager.registerListener(this, manager.getDefaultSensor(Sensor.TYPE_LIGHT), SensorManager.SENSOR_DELAY_NORMAL);
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        Sensor sensor = event.sensor;
        if (sensor.getType() == Sensor.TYPE_LIGHT) {
            log("light " + event.values[0]);
            if (event.values[0] == 120) {
                manager.registerListener(this, manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER), SensorManager.SENSOR_DELAY_GAME);
                return;
            }
            manager.unregisterListener(this);
            new Thread(() -> {
                log(ask());
                runOnUiThread(this::finish);
            }).start();
        } else if (sensor.getType() == Sensor.TYPE_ACCELEROMETER && !moved) {
            moved = true;
            log("accelerometer " + event.values[0] + ' ' + event.values[1] + ' ' + event.values[2]);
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
