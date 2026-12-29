package com.bareapk;

/** A rectangle in pixels of the screen. */
public record Bounds(int left, int top, int right, int bottom) {
    static Bounds read(Object value) {
        return new Bounds(Json.integer(value, "left"), Json.integer(value, "top"), Json.integer(value, "right"), Json.integer(value, "bottom"));
    }
}
