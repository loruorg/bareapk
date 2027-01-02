package com.example.facts;

import android.content.Context;
import android.content.pm.PackageManager;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Handler;
import android.os.HandlerThread;
import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.function.Function;
import java.util.stream.Collectors;

/** The sensors: what their lists say, and their first values. */
final class Sensors {
    private static final String LIST = "SensorManager";
    private static final String OF_C = "ASensorManager";
    private static final String NOTHING = "nothing";
    private static final int PATIENCE_S = 3;
    /** Sensors that have a feature of their own. */
    private static final Object[][] FEATURES = {
        {Sensor.TYPE_ACCELEROMETER, PackageManager.FEATURE_SENSOR_ACCELEROMETER},
        {Sensor.TYPE_GYROSCOPE, PackageManager.FEATURE_SENSOR_GYROSCOPE},
        {Sensor.TYPE_MAGNETIC_FIELD, PackageManager.FEATURE_SENSOR_COMPASS},
        {Sensor.TYPE_LIGHT, PackageManager.FEATURE_SENSOR_LIGHT},
        {Sensor.TYPE_PROXIMITY, PackageManager.FEATURE_SENSOR_PROXIMITY},
        {Sensor.TYPE_PRESSURE, PackageManager.FEATURE_SENSOR_BAROMETER},
        {Sensor.TYPE_STEP_COUNTER, PackageManager.FEATURE_SENSOR_STEP_COUNTER},
        {Sensor.TYPE_STEP_DETECTOR, PackageManager.FEATURE_SENSOR_STEP_DETECTOR},
        {Sensor.TYPE_HEART_RATE, PackageManager.FEATURE_SENSOR_HEART_RATE},
        {Sensor.TYPE_AMBIENT_TEMPERATURE, PackageManager.FEATURE_SENSOR_AMBIENT_TEMPERATURE},
        {Sensor.TYPE_RELATIVE_HUMIDITY, PackageManager.FEATURE_SENSOR_RELATIVE_HUMIDITY},
    };

    private Sensors() {}

    /** A number with no more digits than it needs. */
    static String plain(float number) {
        String text = new BigDecimal(Float.toString(number)).stripTrailingZeros().toPlainString();
        return number == 0 ? "0" : text;
    }

    private static String joined(List<Sensor> all, Function<Sensor, Object> of) {
        return all.stream().map(one -> String.valueOf(of.apply(one))).collect(Collectors.joining(", "));
    }

    /** One field of each line of the library. */
    private static String field(String lines, int at) {
        List<String> out = new ArrayList<>();
        for (String line : lines.split("\n")) {
            out.add(line.split("\t", -1)[at]);
        }
        return String.join(", ", out);
    }

    static void ask(Table table, Context context) throws InterruptedException {
        SensorManager manager = context.getSystemService(SensorManager.class);
        List<Sensor> all = manager.getSensorList(Sensor.TYPE_ALL);
        table.ask("sensors.count", LIST, all::size);
        table.ask("sensors.types", LIST, () -> joined(all, Sensor::getStringType));
        table.ask("sensors.names", LIST, () -> joined(all, Sensor::getName));
        table.ask("sensors.vendors", LIST, () -> joined(all, Sensor::getVendor));
        table.ask("sensors.versions", LIST, () -> joined(all, Sensor::getVersion));
        table.ask("sensors.ranges", LIST, () -> joined(all, one -> plain(one.getMaximumRange())));
        table.ask("sensors.resolutions", LIST, () -> joined(all, one -> plain(one.getResolution())));
        table.ask("sensors.powers", LIST, () -> joined(all, one -> plain(one.getPower())));
        table.ask("sensors.min_delays", LIST, () -> joined(all, Sensor::getMinDelay));
        table.ask("sensors.max_delays", LIST, () -> joined(all, Sensor::getMaxDelay));
        table.ask("sensors.wake_ups", LIST, () -> joined(all, Sensor::isWakeUpSensor));

        String lines = Machine.sensors();
        if (lines != null && !lines.isEmpty()) {
            table.ask("sensors.count", OF_C, () -> lines.split("\n").length);
            table.ask("sensors.types", OF_C, () -> field(lines, 0));
            table.ask("sensors.names", OF_C, () -> field(lines, 1));
            table.ask("sensors.vendors", OF_C, () -> field(lines, 2));
            table.ask("sensors.resolutions", OF_C, () -> {
                List<String> out = new ArrayList<>();
                for (String one : field(lines, 3).split(", ")) {
                    out.add(plain(Float.parseFloat(one)));
                }
                return String.join(", ", out);
            });
            table.ask("sensors.min_delays", OF_C, () -> field(lines, 4));
            table.ask("sensors.wake_ups", OF_C, () -> field(lines, 5));
        }
        PackageManager packages = context.getPackageManager();
        for (Object[] feature : FEATURES) {
            String fact = "sensors.has " + feature[1];
            table.ask(fact, LIST, () -> !manager.getSensorList((int) feature[0]).isEmpty());
            table.ask(fact, "hasSystemFeature", () -> packages.hasSystemFeature((String) feature[1]));
        }
        values(table, manager, all);
    }

    /** Asks each sensor that always says something for its first values. */
    private static void values(Table table, SensorManager manager, List<Sensor> all) throws InterruptedException {
        Map<Integer, Sensor> asked = new HashMap<>();
        for (Sensor one : all) {
            boolean isSteady = one.getReportingMode() == Sensor.REPORTING_MODE_CONTINUOUS;
            boolean isLevel = one.getType() == Sensor.TYPE_LIGHT || one.getType() == Sensor.TYPE_PROXIMITY;
            if ((isSteady || isLevel) && one.equals(manager.getDefaultSensor(one.getType()))) {
                asked.put(one.getType(), one);
            }
        }
        Map<Integer, float[]> found = new HashMap<>();
        CountDownLatch open = new CountDownLatch(asked.size());
        HandlerThread thread = new HandlerThread("sensors");
        thread.start();
        SensorEventListener listener = new SensorEventListener() {
            @Override
            public void onSensorChanged(SensorEvent event) {
                synchronized (found) {
                    if (found.putIfAbsent(event.sensor.getType(), event.values.clone()) == null) {
                        open.countDown();
                    }
                }
            }

            @Override
            public void onAccuracyChanged(Sensor sensor, int accuracy) {}
        };
        Handler handler = new Handler(thread.getLooper());
        for (Sensor one : asked.values()) {
            manager.registerListener(listener, one, SensorManager.SENSOR_DELAY_GAME, handler);
        }
        open.await(PATIENCE_S, TimeUnit.SECONDS);
        manager.unregisterListener(listener);
        thread.quit();
        synchronized (found) {
            asked.forEach((type, one) -> {
                String fact = "sensors.values." + one.getStringType();
                float[] values = found.get(type);
                table.ask(fact, LIST, () -> values == null ? NOTHING : joined(values));
                table.ask(fact, OF_C, () -> {
                    String text = Machine.sensed(type, values == null ? 3 : Math.min(values.length, 16));
                    return text == null ? NOTHING : text;
                });
            });
        }
    }

    private static String joined(float[] values) {
        List<String> out = new ArrayList<>();
        for (float one : values) {
            out.add(plain(one));
        }
        return String.join(" ", out);
    }
}
