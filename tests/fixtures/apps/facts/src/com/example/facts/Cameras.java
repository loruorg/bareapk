package com.example.facts;

import android.content.Context;
import android.content.pm.PackageManager;
import android.hardware.Camera;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.util.SizeF;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.Collectors;

/** The cameras. Each answer has one value for each camera, with a space between them. */
final class Cameras {
    private static final String NEW = "CameraManager";
    private static final String OF_C = "ACameraManager";
    private static final String[] SIDES = {"front", "back", "external"};
    private static final String[] LEVELS = {"limited", "full", "legacy", "level_3", "external"};

    private interface Of {
        Object value(CameraCharacteristics one);
    }

    private Cameras() {}

    private static String joined(List<CameraCharacteristics> all, Of of) {
        return all.stream().map(one -> String.valueOf(of.value(one))).collect(Collectors.joining(" "));
    }

    private static String numbers(float[] all) {
        List<String> out = new ArrayList<>();
        for (float one : all) {
            out.add(Sensors.plain(one));
        }
        return String.join(",", out);
    }

    private static String size(SizeF size) {
        return Sensors.plain(size.getWidth()) + "x" + Sensors.plain(size.getHeight());
    }

    static void ask(Table table, Context context) throws CameraAccessException {
        CameraManager manager = context.getSystemService(CameraManager.class);
        List<CameraCharacteristics> all = new ArrayList<>();
        for (String id : manager.getCameraIdList()) {
            all.add(manager.getCameraCharacteristics(id));
        }
        table.ask("cameras.count", NEW, all::size);
        table.ask("cameras.facings", NEW, () -> joined(all, one -> SIDES[one.get(CameraCharacteristics.LENS_FACING)]));
        table.ask("cameras.orientations", NEW, () -> joined(all, one -> one.get(CameraCharacteristics.SENSOR_ORIENTATION)));
        table.ask("cameras.sizes", NEW, () -> joined(all, one -> one.get(CameraCharacteristics.SENSOR_INFO_PIXEL_ARRAY_SIZE)));
        table.ask("cameras.sensor_sizes", NEW, () -> joined(all, one -> size(one.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE))));
        table.ask("cameras.focal_lengths", NEW,
                () -> joined(all, one -> numbers(one.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS))));
        table.ask("cameras.apertures", NEW, () -> joined(all, one -> numbers(one.get(CameraCharacteristics.LENS_INFO_AVAILABLE_APERTURES))));
        table.ask("cameras.flashes", NEW, () -> joined(all, one -> one.get(CameraCharacteristics.FLASH_INFO_AVAILABLE)));
        table.ask("cameras.levels", NEW, () -> joined(all, one -> LEVELS[one.get(CameraCharacteristics.INFO_SUPPORTED_HARDWARE_LEVEL)]));
        ofC(table);
        old(table, all.size());

        PackageManager packages = context.getPackageManager();
        for (int side = 0; side < 2; side++) {
            String name = SIDES[side];
            String feature = side == 0 ? PackageManager.FEATURE_CAMERA_FRONT : PackageManager.FEATURE_CAMERA;
            table.ask("cameras.has_" + name, NEW, () -> joined(all, one -> SIDES[one.get(CameraCharacteristics.LENS_FACING)]).contains(name));
            table.ask("cameras.has_" + name, "hasSystemFeature", () -> packages.hasSystemFeature(feature));
        }
        table.ask("cameras.has_flash", NEW, () -> joined(all, one -> one.get(CameraCharacteristics.FLASH_INFO_AVAILABLE)).contains("true"));
        table.ask("cameras.has_flash", "hasSystemFeature", () -> packages.hasSystemFeature(PackageManager.FEATURE_CAMERA_FLASH));
    }

    private static void ofC(Table table) {
        String lines = Machine.cameras();
        if (lines == null) {
            return;
        }
        List<String> sides = new ArrayList<>();
        List<String> turns = new ArrayList<>();
        List<String> sizes = new ArrayList<>();
        List<String> levels = new ArrayList<>();
        for (String line : lines.isEmpty() ? new String[0] : lines.split("\n")) {
            String[] field = line.split("\t");
            sides.add(SIDES[Integer.parseInt(field[0])]);
            turns.add(field[1]);
            sizes.add(field[2]);
            levels.add(LEVELS[Integer.parseInt(field[3])]);
        }
        table.ask("cameras.count", OF_C, sides::size);
        table.ask("cameras.facings", OF_C, () -> String.join(" ", sides));
        table.ask("cameras.orientations", OF_C, () -> String.join(" ", turns));
        table.ask("cameras.sizes", OF_C, () -> String.join(" ", sizes));
        table.ask("cameras.levels", OF_C, () -> String.join(" ", levels));
    }

    /** The older class. On a phone with many cameras it has fewer of them. */
    @SuppressWarnings("deprecation")
    private static void old(Table table, int count) {
        String way = "Camera";
        if (Camera.getNumberOfCameras() != count) {
            table.ask("cameras.count of the older class", way, Camera::getNumberOfCameras);
            return;
        }
        table.ask("cameras.count", way, Camera::getNumberOfCameras);
        List<String> sides = new ArrayList<>();
        List<String> turns = new ArrayList<>();
        for (int i = 0; i < count; i++) {
            Camera.CameraInfo info = new Camera.CameraInfo();
            Camera.getCameraInfo(i, info);
            sides.add(info.facing == Camera.CameraInfo.CAMERA_FACING_FRONT ? SIDES[0] : SIDES[1]);
            turns.add(String.valueOf(info.orientation));
        }
        table.ask("cameras.facings", way, () -> String.join(" ", sides));
        table.ask("cameras.orientations", way, () -> String.join(" ", turns));
    }
}
