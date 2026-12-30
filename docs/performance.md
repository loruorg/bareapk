---
title: Performance
description: How fast BareAPK draws, and how to measure it on your computer.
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
| 1 | 2.43 | 3.50 |
| 2 | 1.39 | 1.87 |
| 4 | 0.86 | 1.05 |
| 6 | 0.70 | 0.83 |
| 8 | 0.66 | 0.79 |

A session uses up to 8 threads for a frame. When only a part of the screen changes, only that part is drawn again.

## Single operations

Each operation fills the whole 1080 x 2400 screen on the Ryzen 9 7900X. The numbers are the best of 40, in milliseconds.

| Operation | 1 thread | 8 threads |
|---|---|---|
| One colour | 0.14 | 0.10 |
| Half transparent colour | 0.81 | 0.19 |
| Colour with the blend mode Multiply | 3.03 | 0.58 |
| Linear gradient | 7.09 | 1.09 |
| Radial gradient | 7.30 | 1.09 |
| Bitmap, scaled to the screen | 8.07 | 1.09 |
| Bitmap tiles, not scaled | 3.59 | 0.49 |
| Bitmap tiles, scaled | 11.9 | 1.62 |
| Bitmap tiles, turned | 43.7 | 5.96 |
| AGSL shader | 13.8 | 2.40 |
| Layer with an alpha value | 2.24 | 0.42 |
| 60 lines of text | 1.45 | 0.41 |

## Measure it yourself

The fonts come from a platform image, so make one first with `bareapk image`. Then run this in the repository:

```bash
BAREAPK_IMAGE=/path/to/image cargo run --release -p bareapk-gfx --example bench
```

The program prints the time of a frame for several thread counts, then the time of the single operations. With the name of
a PNG file as the first argument it also writes the last frame, so you can see what was measured.
