---
title: adb
description: Connect adb, Android Studio and other Android tools to an app that runs in BareAPK.
order: 7
---

A running app can be a device for `adb`. Start it with a port:

```sh
bareapk run notes.apk --adb
```

The program prints the command to connect, for example `adb connect 127.0.0.1:51724`. Without a number after `--adb` it takes a
free port, so many apps can have one each. `adb devices` lists them all.

From a program, set `adb_port` when you start the app (`adbPort` in JavaScript and Java, `AdbPort` in Go and C#). With 0 it takes a
free port, and `adb` in the result of `info` has the address:

```python
app = runtime.start("notes.apk", adb_port=0)
print(app.info().adb)
```

## Who can connect

Only programs on this computer reach the port, and only with an `adb` key of the user who started the app (`~/.android/adbkey`).
`adb devices` shows `unauthorized` for everybody else.

## What works

| Command | |
|---|---|
| `adb shell`, `adb exec-out` | with and without a terminal, with exit codes |
| `adb logcat` | the log of this app |
| `adb push`, `pull`, `sync` | shared files are in `/sdcard`, files of the app in `/data/data/<package>` after `adb root` |
| `adb forward` | to TCP ports and Unix sockets of the app |
| `adb reverse` | a port of the app leads to your computer, for example to a development server |
| `adb install`, `install-multiple` | another version of the running app |
| `adb root`, `adb unroot` | |

The shell has `am`, `pm`, `input`, `settings`, `dumpsys`, `screencap`, `uiautomator`, `wm`, `monkey`, `content` and the usual
file and text commands. Debuggers cannot attach to Java code yet.

`adb install` ends the app and starts the new version with the same data. The new version needs the same package name and
signature as the app that you started. An older version needs `-d`, unless the app is debuggable. The new version runs until the
session ends. The next `bareapk run` starts the file that you name.
