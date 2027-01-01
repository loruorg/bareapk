package com.bareapk;

import java.util.List;

/**
 * Whether apps can start.
 *
 * @param abis the processor types whose libraries are there
 * @param reason why a setup is needed: missing, incomplete, outdated or missing_abi, or null
 * @param message the same for people, or null
 * @param downloadSize bytes that a setup downloads, or -1 when Google's list could not be read
 * @param setup what a setup does now, or how the last one failed, or null
 * @param browser the browser that shows the web pages of apps
 */
public record PlatformStatus(
        boolean installed, int api, List<String> abis, String reason, String message, long downloadSize, SetupEvent setup,
        BrowserStatus browser) {
    static PlatformStatus read(Object value) {
        Object setup = Json.field(value, "setup");
        return new PlatformStatus(
                Json.bool(value, "installed"),
                Json.integer(value, "api"),
                Json.list(Json.field(value, "abis"), String.class::cast),
                Json.text(value, "reason"),
                Json.text(value, "message"),
                Json.field(value, "download_size") == null ? -1 : Json.number(value, "download_size"),
                setup == null ? null : SetupEvent.read(setup),
                BrowserStatus.read(Json.field(value, "browser")));
    }
}
