---
title: Performance
description: How fast BareAPK starts, draws, and runs the Java and machine code of apps, how much memory a session takes, and how to measure it on your computer.
order: 60
---

BareAPK draws the user interface of an app on the processor, with SIMD instructions and several threads. No graphics
card is necessary.

## Frames of a scrolling list

The picture is 1080 x 2400 pixels, the size of a phone screen. The list has photos with round corners, two sizes of text,
icons, shadows and dividers, and it moves by a few pixels for each frame, so every pixel changes. The numbers are the
median of 200 frames in milliseconds. A display with 60 pictures per second leaves 16.7 ms for each.

| Threads | Apple M4 Max | Ryzen 9 7900X |
|---|---|---|
| 1 | 2.43 | 3.36 |
| 2 | 1.39 | 1.88 |
| 4 | 0.86 | 1.02 |
| 6 | 0.70 | 0.90 |
| 8 | 0.66 | 0.78 |

A session uses up to 8 threads for a frame. When only a part of the screen changes, only that part is drawn again.

## Single operations

Each operation fills the whole 1080 x 2400 screen on the Ryzen 9 7900X. The numbers are the best of 40, in milliseconds.

| Operation | 1 thread | 8 threads |
|---|---|---|
| One color | 0.14 | 0.08 |
| Half transparent color | 0.81 | 0.16 |
| Color with the blend mode Multiply | 3.04 | 0.54 |
| Linear gradient | 8.29 | 1.15 |
| Radial gradient | 8.50 | 1.11 |
| Bitmap, scaled to the screen | 7.86 | 1.47 |
| Bitmap tiles, not scaled | 3.61 | 0.64 |
| Bitmap tiles, scaled | 11.7 | 1.62 |
| Bitmap tiles, turned | 43.6 | 5.95 |
| AGSL shader | 15.0 | 1.99 |
| Layer with an alpha value | 2.22 | 0.31 |
| 60 lines of text | 1.47 | 0.41 |

## Start of an app

`bareapk run notes.apk --headless --timing` prints how long each part of a start takes, up to the first picture: the files of the
app, the kernel of the session, the runtime, the `Application`, the first activity, and its first layout and drawing. For each part
there is the time on the clock, the time of all processors and the number of page faults. Programs get the same numbers in `start` of
`stats`.

## Java code of apps

A program with an empty `main` ends 9.5 ms after its process started on an Apple M4 Max, and after 13.7 ms on a Ryzen 9
7900X. This is the median of 30 and of 20 runs with the platform files in the cache of the system. It includes loading the
core libraries of Android.

BareAPK starts with an interpreter. Methods and loops that run often become machine code in the background. JDK 21 runs the
same programs on the same Mac for comparison. Each number is the best of at least 20 runs, in milliseconds.

| Program | JDK, M4 Max | BareAPK, M4 Max | BareAPK, Ryzen 9 7900X |
|---|---|---|---|
| Sieve up to 2,000,000 | 3.4 | 4.0 | 4.5 |
| Fannkuch of 8 | 1.1 | 0.8 | 0.8 |
| Binary trees, depth 16 | 1.6 | 3.9 | 4.0 |
| 60,000 built strings | 3.7 | 7.4 | 6.5 |
| `HashMap`, 200,000 changes and look-ups | 2.6 | 6.6 | 11.7 |
| Fibonacci of 27, recursive | 0.3 | 0.8 | 0.6 |
| Bodies in space, 100,000 steps | 2.6 | 2.8 | 2.9 |
| 3,000,000 calls through an interface | 5.2 | 4.5 | 5.4 |
| Matrix of `long`, 120 x 120 | 0.8 | 1.7 | 2.3 |
| Sorting 30,000 `Integer` with a lambda | 4.5 | 3.4 | 3.8 |

The interpreter alone, against the interpreter of the JDK (`-Xint`):

| Program | JDK, M4 Max | BareAPK, M4 Max | BareAPK, Ryzen 9 7900X |
|---|---|---|---|
| Sieve up to 2,000,000 | 56.8 | 35.2 | 42.3 |
| Fannkuch of 8 | 8.8 | 4.5 | 6.5 |
| Binary trees, depth 16 | 47.9 | 20.4 | 20.0 |
| 60,000 built strings | 171.1 | 47.4 | 50.5 |
| `HashMap`, 200,000 changes and look-ups | 133.5 | 83.3 | 95.0 |
| Fibonacci of 27, recursive | 9.1 | 6.8 | 8.2 |
| Bodies in space, 100,000 steps | 31.9 | 31.0 | 42.5 |
| 3,000,000 calls through an interface | 59.2 | 47.6 | 53.5 |
| Matrix of `long`, 120 x 120 | 14.0 | 11.6 | 20.1 |
| Sorting 30,000 `Integer` with a lambda | 37.2 | 23.3 | 32.0 |

## Machine code of apps

The same C program, compiled for Android on arm64 and for the computer itself, on the Ryzen 9 7900X under Linux. The
numbers are the best of 5 runs, in milliseconds.

| Part | Native | Translated | Interpreted |
|---|---|---|---|
| Linked lists | 5.3 | 5.7 | 294.9 |
| Matrix of integers | 2.8 | 9.2 | 618.3 |
| State machine | 1.5 | 3.4 | 275.1 |
| CRC-32, bit by bit | 2.5 | 1.4 | 59.2 |
| Bodies in space, `double` | 1.5 | 1.8 | 126.4 |
| Vectors, `float` | 0.4 | 0.6 | 83.4 |
| Recursive calls | 1.2 | 3.3 | 111.2 |
| `qsort` | 8.0 | 17.3 | 285.6 |
| `malloc`, `strlen`, `snprintf` | 0.6 | 4.7 | 112.3 |

On an Apple M4 Max, where the code of the app is copied, the same parts take 0.8 to 1.8 times the native time.

A call from Java into a library of the app and back takes 75 ns on the Ryzen, and so does a call from the library into
Java. The C library and the linker of Android are ready after 11 ms.

## Memory of a session

50 open source apps ran one after the other on a Ryzen 9 8945HX under Linux, without a network and with the start image of
`bareapk prepare`. Six seconds after the first picture nobody had touched the app. Private memory is what no other process
shares.

| | Median | Mean |
|---|---|---|
| Private memory | 4 MB | 7.5 MB |
| Resident memory | 10 MB | 23.0 MB |

The mean is higher because a few apps still work at that time, such as games and apps with a large library of their own.

When an app shows no new pictures, the session gives up its caches and packs its Java heap. This happens about four seconds
after the start, and a touch brings everything back. After 30 more seconds it also packs the memory of machine code in the app.
50 sessions of the same small app, side by side, take 156 MB together 45 seconds after their start, or 3.1 MB each. While nobody
uses them, none of their threads runs.

On a Mac with an Apple processor the same apps take 9 MB (median) and 23 MB (mean), 40 seconds after the first picture.
This is the footprint, which the Activity Monitor calls memory.

## Measure it yourself

The fonts come from a platform image, so make one first with `bareapk image`. Then run this in the repository:

```bash
BAREAPK_IMAGE=/path/to/image cargo run --release -p bareapk-gfx --example bench
```

The program prints the time of a frame for several thread counts, then the time of the single operations. With the name of
a PNG file as the first argument it also writes the last frame, so you can see what was measured.

`bareapk memory APP.apk --offline` starts an app and lists what its memory is used for, six seconds after the first picture.

For Java code, build the test programs, and run `Speed` with the argument `time`:

```bash
ANDROID_HOME=/path/to/sdk JAVA_HOME=/path/to/jdk cargo xtask java-fixtures Speed
cargo run --release -p bareapk-vm --example run -- --image /path/to/image target/fixtures/java/programs.dex Speed time
```

`--jit off` in front of the file measures the interpreter alone.

For machine code, build the test programs with the Android NDK, and run one with and without the interpreter:

```bash
ANDROID_HOME=/path/to/sdk JAVA_HOME=/path/to/jdk cargo xtask native-fixtures
export BAREAPK_IMAGE=/path/to/image
cargo run --release -p bareapk-native --example run -- target/fixtures/native/bench 20
cargo run --release -p bareapk-native --example run -- --interpret target/fixtures/native/bench 20
cargo test --release -p bareapk-native --test jni speed -- --ignored --nocapture
```
