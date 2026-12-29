package com.bareapk;

/** A notification of an app. The tag and the channel can be null. */
public record Notification(int id, String tag, String channel, String title, String text) {
    static Notification read(Object value) {
        return new Notification(
                Json.integer(value, "id"), Json.text(value, "tag"), Json.text(value, "channel"), Json.text(value, "title"), Json.text(value, "text"));
    }
}
