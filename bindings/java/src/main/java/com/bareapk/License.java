package com.bareapk;

/** Google's license for the platform files. */
public record License(String id, String text) {
    static License read(Object value) {
        return new License(Json.text(value, "id"), Json.text(value, "text"));
    }
}
