package com.bareapk;

import java.util.List;

/**
 * State of an app. The activity and the ABI can be null. {@code adb} is the address for {@code adb connect}, or null if the
 * app was started without a port for it. {@code startImage} says that the app began with the start image of the platform,
 * which makes its start faster. {@code appImage} says that it got its classes from the image that an earlier start of it left.
 *
 * @param openPorts the servers of the app that others reach now
 * @param isSecure the app wants no pictures of what is on its screen now
 */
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
        int apiLevel,
        String adb,
        List<OpenPort> openPorts,
        boolean startImage,
        boolean appImage,
        boolean isSecure) {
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
                Json.integer(value, "api_level"),
                Json.text(value, "adb"),
                Json.list(Json.field(value, "open_ports"), OpenPort::read),
                Json.bool(value, "start_image"),
                Json.bool(value, "app_image"),
                Json.bool(value, "is_secure"));
    }
}
