package com.bareapk;

/**
 * What an app uses.
 *
 * @param soundGaps how often the sound broke off and went on, because the app or this computer was late
 */
public record Stats(
        long memoryBytes,
        long residentBytes,
        long javaHeapBytes,
        long cpuMillis,
        long uptimeMillis,
        long frames,
        long jankyFrames,
        int threads,
        long soundGaps) {
    static Stats read(Object value) {
        return new Stats(
                Json.number(value, "memory_bytes"),
                Json.number(value, "resident_bytes"),
                Json.number(value, "java_heap_bytes"),
                Json.number(value, "cpu_ms"),
                Json.number(value, "uptime_ms"),
                Json.number(value, "frames"),
                Json.number(value, "janky_frames"),
                Json.integer(value, "threads"),
                Json.number(value, "sound_gaps"));
    }
}
