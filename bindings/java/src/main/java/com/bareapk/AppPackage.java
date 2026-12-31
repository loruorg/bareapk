package com.bareapk;

import java.util.List;

/**
 * What an APK file is.
 *
 * @param abis the processors that its machine code is for, empty when it has none
 * @param mainActivity the activity that opens first, or null
 * @param icon a PNG file, or null without a size and when the resources are not enough to draw it
 * @param signers the SHA-256 of each signing certificate, empty without a valid signature
 * @param lineage the certificates that the maker used before, oldest first
 * @param signatureError why the signature is not valid, or null
 */
public record AppPackage(
        String packageName,
        String label,
        String versionName,
        long versionCode,
        int minSdk,
        int targetSdk,
        List<String> abis,
        List<String> permissions,
        String mainActivity,
        byte[] icon,
        List<String> signers,
        List<String> lineage,
        String signatureError) {
    static AppPackage read(Object value) {
        return new AppPackage(
                Json.text(value, "package"),
                Json.text(value, "label"),
                Json.text(value, "version_name"),
                Json.number(value, "version_code"),
                Json.integer(value, "min_sdk"),
                Json.integer(value, "target_sdk"),
                Json.list(Json.field(value, "abis"), String.class::cast),
                Json.list(Json.field(value, "permissions"), String.class::cast),
                Json.text(value, "main_activity"),
                Json.bytes(value, "icon"),
                Json.list(Json.field(value, "signers"), String.class::cast),
                Json.list(Json.field(value, "lineage"), String.class::cast),
                Json.text(value, "signature_error"));
    }
}
