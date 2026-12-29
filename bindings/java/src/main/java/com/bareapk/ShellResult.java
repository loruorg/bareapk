package com.bareapk;

/** Exit code and output of a shell command. */
public record ShellResult(int code, String output) {
    static ShellResult read(Object value) {
        return new ShellResult(Json.integer(value, "code"), Json.text(value, "output"));
    }
}
