package com.example.facts;

import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.BatteryManager;
import android.os.PowerManager;
import android.provider.Settings;
import java.util.Locale;

/** The battery. Its numbers are those of `BatteryManager`, and the units those of the files of the kernel. */
final class Power {
    private static final String FOLDER = "/sys/class/power_supply/battery/";

    private Power() {}

    /** The word of the kernel for a state of `BatteryManager`. */
    private static String state(int number) {
        switch (number) {
            case BatteryManager.BATTERY_STATUS_CHARGING:
                return "Charging";
            case BatteryManager.BATTERY_STATUS_DISCHARGING:
                return "Discharging";
            case BatteryManager.BATTERY_STATUS_FULL:
                return "Full";
            case BatteryManager.BATTERY_STATUS_NOT_CHARGING:
                return "Not charging";
            default:
                return "Unknown";
        }
    }

    static void ask(Table table, Context context) {
        BatteryManager manager = context.getSystemService(BatteryManager.class);
        Intent now = context.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        int plugged = now.getIntExtra(BatteryManager.EXTRA_PLUGGED, -1);
        int status = now.getIntExtra(BatteryManager.EXTRA_STATUS, -1);
        String percent = "battery.percent";
        table.ask(percent, "ACTION_BATTERY_CHANGED", () -> 100 * now.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                / now.getIntExtra(BatteryManager.EXTRA_SCALE, -1));
        table.ask(percent, "BATTERY_PROPERTY_CAPACITY", () -> manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY));
        table.ask(percent, FOLDER + "capacity", () -> Ways.value(FOLDER + "capacity"));
        table.ask("battery.status", "ACTION_BATTERY_CHANGED", () -> state(status));
        table.ask("battery.status", "BATTERY_PROPERTY_STATUS", () -> state(manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_STATUS)));
        table.ask("battery.status", FOLDER + "status", () -> Ways.value(FOLDER + "status"));
        table.ask("battery.is_charging", "isCharging", manager::isCharging);
        table.ask("battery.is_charging", "ACTION_BATTERY_CHANGED", () -> plugged != 0
                && (status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL));
        table.ask("battery.plugged", "ACTION_BATTERY_CHANGED", () -> plugged);
        table.ask("battery.health", "ACTION_BATTERY_CHANGED", () -> now.getIntExtra(BatteryManager.EXTRA_HEALTH, -1));
        table.ask("battery.temperature", "ACTION_BATTERY_CHANGED", () -> tenths(now.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1)));
        table.ask("battery.temperature", FOLDER + "temp", () -> tenths(Integer.parseInt(Ways.value(FOLDER + "temp"))));
        table.ask("battery.voltage_mv", "ACTION_BATTERY_CHANGED", () -> now.getIntExtra(BatteryManager.EXTRA_VOLTAGE, -1));
        table.ask("battery.voltage_mv", FOLDER + "voltage_now", () -> Long.parseLong(Ways.value(FOLDER + "voltage_now")) / 1000);
        table.ask("battery.technology", "ACTION_BATTERY_CHANGED", () -> now.getStringExtra(BatteryManager.EXTRA_TECHNOLOGY));
        table.ask("battery.technology", FOLDER + "technology", () -> Ways.value(FOLDER + "technology"));
        table.ask("battery.current_ma", "BATTERY_PROPERTY_CURRENT_NOW", () -> microamperes(manager.getIntProperty(
                BatteryManager.BATTERY_PROPERTY_CURRENT_NOW)));
        table.ask("battery.current_ma", FOLDER + "current_now", () -> microamperes(Integer.parseInt(Ways.value(FOLDER + "current_now"))));
        table.ask("battery.capacity_mah", "PowerProfile", () -> {
            Class<?> profile = Class.forName("com.android.internal.os.PowerProfile");
            Object own = profile.getConstructor(Context.class).newInstance(context);
            return Math.round((Double) profile.getMethod("getBatteryCapacity").invoke(own));
        });
        table.ask("battery.capacity_mah", "charge and percent", () -> {
            int charge = manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER);
            int level = manager.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY);
            return charge == Integer.MIN_VALUE || level == 0 ? null : Math.round(charge / 10.0 / level);
        });
        table.ask("battery.capacity_mah", FOLDER + "charge_full_design",
                () -> Long.parseLong(Ways.value(FOLDER + "charge_full_design")) / 1000);
        table.ask("battery.cycles", "ACTION_BATTERY_CHANGED", () -> now.hasExtra(BatteryManager.EXTRA_CYCLE_COUNT)
                ? now.getIntExtra(BatteryManager.EXTRA_CYCLE_COUNT, -1) : null);
        table.ask("battery.cycles", FOLDER + "cycle_count", () -> Ways.value(FOLDER + "cycle_count"));
        table.ask("battery.is_power_save", "PowerManager", () -> context.getSystemService(PowerManager.class).isPowerSaveMode());
        table.ask("battery.is_power_save", "Settings.Global", () ->
                Settings.Global.getInt(context.getContentResolver(), "low_power", 0) != 0);
    }

    private static String tenths(int value) {
        return String.format(Locale.ROOT, "%.1f", value / 10f);
    }

    private static String microamperes(int value) {
        return value == Integer.MIN_VALUE ? null : String.valueOf(Math.round(value / 1000f));
    }
}
