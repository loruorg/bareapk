---
title: Graphics
description: Which graphics an app gets in BareAPK (the processor, OpenGL ES or Vulkan), what your computer needs for it, and what to do when an app says that it needs Vulkan.
order: 58
---

You choose nothing here. BareAPK looks at the app and at your computer.

| The app draws with | BareAPK uses |
|---|---|
| views or Compose | the processor |
| OpenGL ES 1.1 to 3.2 | the processor for little work, the graphics card for more |
| Vulkan, and it can use OpenGL ES too | OpenGL ES |
| Vulkan only | the Vulkan of your computer |

## OpenGL ES

Every app starts on the processor, because the driver of a graphics card needs 100 MB or more. A game that draws much moves to the card after some seconds. The
card works through Metal on a Mac, through Vulkan on Linux, and through Vulkan or Direct3D 12 on Windows.

Without a graphics card, OpenGL ES stays on the processor. To keep an app there on any computer, start it with `--software-graphics`.

## Vulkan

Some games cannot draw without Vulkan, for example those of Godot 4.0 to 4.3 with the renderer "Mobile". They need 64-bit code and this on your computer:

| System | Needed |
|---|---|
| Windows | the driver from the maker of your graphics card |
| Linux | the driver of your graphics card, for AMD and Intel the Vulkan package of Mesa |
| macOS | `bareapk setup`, which gets MoltenVK by Khronos (5 MB). `bareapk setup --vulkan` gets only that |

A Vulkan driver that works on the processor, such as `llvmpipe`, is not used.

Phones read compressed pictures in the formats ETC2 and ASTC, and most cards of computers do not. BareAPK unpacks them, so they need more memory of the card than on
a phone.

## When Vulkan is missing

The log has one of these sentences, and the crash report begins with it if the app crashes:

| Sentence | What helps |
|---|---|
| The app needs Vulkan to draw, and this computer has no graphics driver with Vulkan. | Install the driver of your graphics card. |
| The app needs Vulkan to draw. `bareapk setup --vulkan` gets it for this Mac. | Run that command, then start the app again. |
| The app needs Vulkan to draw, and BareAPK has Vulkan only for apps with 64-bit code. | Look for a version of the app with `arm64-v8a` or `x86_64` code. |
| The app needs Vulkan to draw, and this session runs without the graphics card. | Start it without `--software-graphics`. |
| The app asked for Vulkan, got none, and has not begun to draw with OpenGL ES since then. | Please [report the app](https://github.com/loruorg/bareapk/issues). |
