package com.bareapk;

/**
 * Which browser shows the web pages of apps.
 *
 * @param own whether a setup got it
 * @param version its version, or null
 * @param path its program, or null
 * @param reason why there is something to do: missing, outdated or unsupported, or null. A setup cannot help with the last one
 * @param message the same for people, or null
 * @param downloadSize bytes that a setup downloads for it
 * @param terms address of Google's terms for the browser of a setup
 */
public record BrowserStatus(
        boolean installed, boolean own, String version, String path, String reason, String message, long downloadSize, String terms) {
    static BrowserStatus read(Object value) {
        return new BrowserStatus(
                Json.bool(value, "installed"),
                Json.bool(value, "own"),
                Json.text(value, "version"),
                Json.text(value, "path"),
                Json.text(value, "reason"),
                Json.text(value, "message"),
                Json.number(value, "download_size"),
                Json.text(value, "terms"));
    }
}
