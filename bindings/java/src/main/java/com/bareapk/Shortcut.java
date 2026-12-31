package com.bareapk;

/**
 * Something that an app offers to open from outside.
 *
 * @param longLabel a longer name, for a place with more room, or null
 */
public record Shortcut(String id, String label, String longLabel) {
    static Shortcut read(Object value) {
        return new Shortcut(Json.text(value, "id"), Json.text(value, "label"), Json.text(value, "long_label"));
    }
}
