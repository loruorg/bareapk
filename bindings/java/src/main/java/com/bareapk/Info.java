package com.bareapk;

/** State of an app. The activity and the ABI can be null. */
public record Info(
        String packageName,
        String label,
        String versionName,
        long versionCode,
        String activity,
        int width,
        int height,
        int density,
        String orientation,
        boolean paused,
        String abi,
        int apiLevel) {
    static Info read(Object value) {
        return new Info(
                Json.text(value, "package"),
                Json.text(value, "label"),
                Json.text(value, "version_name"),
                Json.number(value, "version_code"),
                Json.text(value, "activity"),
                Json.integer(value, "width"),
                Json.integer(value, "height"),
                Json.integer(value, "density"),
                Json.text(value, "orientation"),
                Json.bool(value, "paused"),
                Json.text(value, "abi"),
                Json.integer(value, "api_level"));
    }
}
