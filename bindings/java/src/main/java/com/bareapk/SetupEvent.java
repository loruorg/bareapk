package com.bareapk;

/**
 * What a setup does now.
 *
 * @param kind waiting, download, interrupted, verify, unpack, prepare, finished or failed
 * @param done bytes, or for unpack the number of the part
 * @param total bytes, or for unpack the number of parts
 * @param seconds the time until the next try, for interrupted
 * @param name the part that is unpacked, or null
 * @param warning why apps start slower than they could, or null
 * @param error why the setup failed, or null
 */
public record SetupEvent(String kind, long done, long total, long seconds, String name, String warning, BareApkException error) {
    static SetupEvent read(Object value) {
        Object error = Json.field(value, "error");
        return new SetupEvent(
                Json.text(value, "event"),
                Json.number(value, "done"),
                Json.number(value, "total"),
                Json.number(value, "seconds"),
                Json.text(value, "name"),
                Json.text(value, "warning"),
                error == null ? null : BareApkException.read(error));
    }
}
