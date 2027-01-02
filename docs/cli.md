---
title: Commands
description: Every command and option of the bareapk program.
order: 9
---

`bareapk --help` prints the commands, and `bareapk COMMAND --help` the options of one.

## setup

Get the Android platform files from Google, and a browser if there is none. Apps need them. Once is enough.

```sh
bareapk setup
```

| Option | Meaning |
|---|---|
| `--api API` | Android API level. Without it, that of the installed platform, else 34 |
| `--abi TYPE` | Add the libraries for another processor type to the installed platform: x86_64 or armeabi-v7a |
| `--package ZIP` | Use a package that you downloaded yourself |
| `--vulkan` | Get only Vulkan for games on a Mac, 5 MB from Khronos |
| `--browser` | Get only what is missing, such as a browser for the web pages of apps on a computer that has none |
| `--no-browser` | Get no browser. Without this, a computer that has none gets one |
| `--accept-license` | Say that you have read Google's license and accept it |
| `--json` | Print each step as a line of JSON, for a program that shows them |

## info

Show what an APK is, without starting it.

```sh
bareapk info APK...
```

| Option | Meaning |
|---|---|
| `APK` | An APK and its splits, or an archive with split APKs |
| `--json` | Print JSON |
| `--icon SIZE` | Put the icon into the JSON, as a PNG in Base64 with this width and height in pixels |

## run

Open an app in a window.

```sh
bareapk run APK [SPLITS]...
```

| Option | Meaning |
|---|---|
| `APK` | An APK, or an archive with split APKs (.apks, .xapk, .apkm) |
| `SPLITS` | Split APKs of the same app |
| `--profile PROFILE` | Each profile of an app has its own data. Default: `default` |
| `--device FILE` | JSON file that describes the phone that the app sees. `bareapk actions` lists its fields under `device` |
| `--size WIDTHxHEIGHT` | Size of the screen in pixels, for example 1080x2400. The window then scales the picture. Without this option the screen follows the window |
| `--density DENSITY` | Density of the screen in dots per inch, for example 420 |
| `--system-bars` | Show the bars of a phone: time, battery, back and home |
| `--landscape` | Hold the device sideways |
| `--dark` | Use the dark theme. Without `--dark` and `--light`, a window has the theme of this computer |
| `--light` | Use the light theme |
| `--locale LOCALE` | Language, for example de-DE |
| `--time-zone ZONE` | Time zone, for example Europe/Berlin |
| `--accept-license` | Say that you have read Google's license and accept it. When the app needs the libraries for another processor type, BareAPK then gets them without a question |
| `--offline` | Give the app no network |
| `--proxy URL` | Send all connections through a proxy: http://host:port or socks5://user:password@host:port |
| `--open-ports WHO` | Who reaches the servers of the app: off, computer (programs on this computer, through 127.0.0.1) or network (all computers in the network). Default: `computer` |
| `--activity ACTIVITY` | Activity to open in place of the main one |
| `--shortcut ID` | ID of a shortcut to open instead of the main activity |
| `--title TITLE` | Title of the window in place of the name of the app |
| `--headless` | Show no window. The app is then silent |
| `--sound` | Play the sound of an app without a window |
| `--mute` | Play no sound |
| `--notifications` | Show the notifications of the app as notifications of this computer |
| `--software-graphics` | Draw OpenGL on the processor, without the graphics card |
| `--microphone` | Let the app hear the microphone of this computer. Without it the app records silence |
| `--share FOLDER` | Folder of this computer that the app sees as /sdcard/Computer |
| `--adb PORT` | Let adb connect to the app on this port of 127.0.0.1. Without a number it takes a free one |
| `--timing` | Print how long each part of the start took, and stop the app after its first picture |
| `--log LEVEL` | Print the log of the app from this level: verbose, debug, info, warn, error |

## open

Give a link to the app that waits for it, such as the last address of a page for signing in. The browser of this computer does this by itself for the schemes of an app with a window.

```sh
bareapk open LINK
```

| Option | Meaning |
|---|---|
| `LINK` | The link, for example org.example.mail:/signed-in?code=5 |

## memory

Open an app without a window and show what its memory is used for.

```sh
bareapk memory APK
```

| Option | Meaning |
|---|---|
| `APK` | An APK, or an archive with split APKs (.apks, .xapk, .apkm) |
| `--after AFTER` | Seconds after the first picture. Default: `6` |
| `--size WIDTHxHEIGHT` | Size of the screen in pixels. Default: `720x1280` |
| `--density DENSITY` | Density of the screen in dots per inch. Default: `320` |
| `--code` | Show which code has the memory of the allocator. The app gets slower |
| `--software-graphics` | Draw OpenGL on the processor, without the graphics card |
| `--offline` | Give the app no network |
| `--lines LINES` | Lines of each list. Default: `40` |
| `--json` | Print JSON |

## serve

Start the HTTP API and the MCP server on this computer.

```sh
bareapk serve
```

| Option | Meaning |
|---|---|
| `--port PORT` | Port on 127.0.0.1. Default: `47400` |

## mcp

Serve MCP over standard input and output, for AI clients that start their servers.

```sh
bareapk mcp
```

## token

Print the token that clients of the HTTP API need.

```sh
bareapk token
```

## prepare

Make the first start of an app as fast as the later ones. It runs for some seconds without a window and a network.

```sh
bareapk prepare APK...
```

| Option | Meaning |
|---|---|
| `APK` | An APK and its splits, or an archive with split APKs. For a platform folder this makes its start image, as `setup` does |

## Options of every command

| Option | Meaning |
|---|---|
| `--data FOLDER` | Folder for platform files, profiles and the API token, in place of the one of the user |
| `--image FOLDER` | Platform folder to use, in place of an installed one |
