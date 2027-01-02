package com.example.facts;

/** The ways of machine code. Each gives null when the phone has no answer. */
final class Machine {
    static {
        System.loadLibrary("facts");
    }

    private Machine() {}

    static native String property(String name);

    static native String longProperty(String name);

    /** `uname`: 0 to 4 are system, node, release, version and machine. */
    static native String uname(int part);

    static native String file(String path);

    static native long sysconf(int name);

    static native long auxiliary(int type);

    /** `sysinfo`: 0 is all memory, 1 is the free one, 2 the seconds since the start. */
    static native long sysinfo(int part);

    /** `statfs`: 0 is the size, 1 what is free for an app. */
    static native long storage(String path, int part);

    /** In milliseconds: 0 is the clock of the day, 1 the time since the start with sleep, 2 that without, 3 `gettimeofday`, 4 `time`. */
    static native long clock(int which);

    static native int affinity();

    static native String zone();

    /** `name address/bits`, one line each, without the loopback. */
    static native String addresses();

    /** `AConfiguration`: 0 density, 1 width and 2 height in dp, 3 `mcc`, 4 `mnc`, 5 the language with its country. */
    static native String configuration(android.content.res.AssetManager assets, int part);

    /** `EGL` and `OpenGL ES` of a context that the library makes: lines of a name, a tab and a value. */
    static native String graphics();

    /** `VkPhysicalDeviceProperties`, in the same form. */
    static native String vulkan();

    /** `ASensorManager`: for each sensor a line with type, name, vendor, resolution, smallest delay and if it wakes the phone. */
    static native String sensors();

    /** The first values of the usual sensor of a type. */
    static native String sensed(int type, int count);

    /** `ACameraManager`: for each camera a line with side, turn, size and level. */
    static native String cameras();

    /** The codec that the phone takes for a type. */
    static native String codec(String type, boolean isEncoder);

    /** `AAudio`: 0 is the rate, 1 the frames of each step. */
    static native int stream(int part);
}
