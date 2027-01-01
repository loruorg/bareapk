package com.bareapk;

import java.util.Collections;
import java.util.Map;

/**
 * Something that happened in an app. The kind is {@code started}, {@code first_frame}, {@code activity}, {@code log},
 * {@code toast}, {@code notifications}, {@code shortcuts}, {@code open_url}, {@code open_ports},
 * {@code install_app}, {@code resized}, {@code not_responding}, {@code needs} or {@code ended}.
 */
public record Event(String kind, Map<String, Object> fields) {
    static Event read(Object value) {
        return new Event(Json.text(value, "event"), Collections.unmodifiableMap(Json.object(value)));
    }

    /** A field as text, or null. */
    public String text(String name) {
        Object value = fields.get(name);
        return value == null ? null : value.toString();
    }
}
