package com.bareapk;

/** A line of the log. */
public record LogLine(long timeMillis, String level, String tag, String message, int thread) {
    static LogLine read(Object value) {
        return new LogLine(
                Json.number(value, "time_ms"),
                Json.text(value, "level"),
                Json.text(value, "tag"),
                Json.text(value, "message"),
                Json.integer(value, "thread"));
    }
}
