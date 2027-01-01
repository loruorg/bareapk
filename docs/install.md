---
title: Install
description: Install BareAPK with pip, npm, cargo or a download, get the Android files from Google, and open an app.
order: 1
---

## Get the program

Take the one that you have already:

```sh
pip install bareapk
```

```sh
npm install -g @bareapk/bareapk
```

```sh
cargo install --locked bareapk
```

pip and npm bring a finished program. cargo builds it, which needs Rust 1.95 or newer and some minutes.

You can also unpack a file from the [releases on GitHub](https://github.com/loruorg/bareapk/releases) and put `bareapk` into a folder
of your `PATH`:

| System | Processor | File `bareapk-VERSION-` ... |
|---|---|---|
| macOS 11 or newer | Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS 11 or newer | Intel | `x86_64-apple-darwin.tar.gz` |
| Windows 10 or newer | x64 | `x86_64-pc-windows-msvc.zip` |
| Windows 11 | arm64 | `aarch64-pc-windows-msvc.zip` |
| Linux with glibc 2.35 or newer | x86-64 | `x86_64-unknown-linux-gnu.tar.gz` |
| Linux with glibc 2.35 or newer | arm64 | `aarch64-unknown-linux-gnu.tar.gz` |

Ubuntu 22.04, Debian 12 and Fedora 36 have glibc 2.35 or newer. `SHA256SUMS` on the same page has the checksum of each file. The files
`bareapk-c-VERSION-...` have the header and the library for [C programs](languages.md#c-and-c).

macOS blocks a program that a browser has downloaded, because Apple has not checked this one. Remove the mark once:

```sh
xattr -d com.apple.quarantine bareapk
```

## Get the Android files

```sh
bareapk setup
```

Apps need parts of Android 14, and BareAPK does not contain them. `setup` shows Google's license, downloads about 700 MB from Google after you accept it, and
keeps about 230 MB. You do this once.

Some apps have machine code only for another processor type. `bareapk run` tells you when an app needs such a library set and offers to get it. To get it
before:

```sh
bareapk setup --abi armeabi-v7a
bareapk setup --abi x86_64
```

In a script, add `--accept-license` after you have read the license.

On a Mac, `setup` also downloads 5 MB from GitHub: MoltenVK by Khronos, for games that need Vulkan. `bareapk setup --vulkan` gets only that file. If you
have your own build, put it into the `vulkan` folder of [BareAPK's folder](#remove-it) as `libMoltenVK.dylib`, and `setup` downloads none. Windows and Linux have
Vulkan with the driver of the graphics card.

Google refuses downloads from some networks. Then use another network, or download the package elsewhere and run `bareapk setup --package FILE.zip`.

## Open an app

You need the APK file of an app. [F-Droid](https://f-droid.org) has thousands of open source apps to download, for example this game:

```sh
curl -LO https://f-droid.org/repo/com.sidhant.pipes_22.apk
bareapk run com.sidhant.pipes_22.apk
```

Archives with split APKs (`.apks`, `.xapk`, `.apkm`) work too. The first start of an app takes longer than the next ones, because BareAPK keeps machine code
and prepared files for them.

[Use an app in a window](window.md) has the keys and the mouse. [Commands](cli.md) has all options.

## What else you need

Apps that show web pages need Chrome, Chromium, Edge or Brave. On a computer without one, `bareapk setup` gets a browser that only
BareAPK uses. `bareapk setup --browser` gets it later. On Ubuntu you install one yourself. [Web pages in apps](web.md) has the details.

On Linux, a window needs `libxkbcommon` and a few X11 libraries that most desktops have. `bareapk run` names the packages when one is missing.

## Remove it

Uninstall the package with the tool that installed it. The Android files, the browser that `bareapk setup` got and the data of your apps are in this folder:

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/bareapk` |
| Windows | `%LOCALAPPDATA%\bareapk\data` |
| Linux | `~/.local/share/bareapk` |
