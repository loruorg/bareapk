package com.bareapk;

/** A server of an app. It has another port on the computer when a program had that of the app already. */
public record OpenPort(int app, int computer) {
    static OpenPort read(Object value) {
        return new OpenPort(Json.integer(value, "app"), Json.integer(value, "computer"));
    }
}
