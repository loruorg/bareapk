package com.bareapk;

/** A request that failed. */
public final class BareApkException extends RuntimeException {
    private static final long serialVersionUID = 1;
    private final String kind;

    BareApkException(String kind, String message) {
        super(message);
        this.kind = kind;
    }

    /** The kind, for programs: {@code not_found}, {@code timeout}, {@code ended} and others. */
    public String kind() {
        return kind;
    }
}
