package com.bareapk;

import java.util.List;

/**
 * A notification of an app. The tag and the channel can be null.
 *
 * @param actions labels of its buttons
 * @param ongoing whether it stays until the app removes it
 */
public record Notification(int id, String tag, String channel, String title, String text,
        List<String> actions, boolean ongoing) {
    static Notification read(Object value) {
        return new Notification(
                Json.integer(value, "id"), Json.text(value, "tag"), Json.text(value, "channel"), Json.text(value, "title"), Json.text(value, "text"),
                Json.list(Json.field(value, "actions"), String::valueOf), Json.bool(value, "ongoing"));
    }
}
