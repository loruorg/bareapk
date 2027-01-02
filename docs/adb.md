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

## As an emulator

`adb` looks for emulators at the odd ports from 5555 to 5585. An app at one of these ports is there without `adb connect`, and its
name has the number of the port below:

```sh
bareapk run game.apk --adb 5555
adb -s emulator-5554 emu sensor set acceleration -4.9:0:8.5
adb -s emulator-5554 emu geo fix 19.82 41.33
```

`adb emu` also knows `sensor get acceleration`. Each app needs its own port. Appium uses `mobile: sensorSet` only for a device with
such a name, so give it `emulator-5554` as `appium:udid`.

`adb emu` sends the text in `~/.emulator_console_auth_token`. BareAPK makes this file when there is none, and accepts nobody without
the text.

## What works

| Command | |
|---|---|
| `adb shell`, `adb exec-out` | with and without a terminal, with exit codes |
| `adb logcat` | the log of this app |
| `adb push`, `pull`, `sync` | shared files are in `/sdcard`, files of the app in `/data/data/<package>` after `adb root`, tools and test files in `/data/local/tmp` |
| `adb forward` | to TCP ports and Unix sockets of the app |
| `adb reverse` | a port of the app leads to your computer, for example to a development server |
| `adb install`, `install-multiple` | another version of the running app, or other apps beside it |
| `adb uninstall` | an app that came with `adb install` beside the first one |
| `adb root`, `adb unroot` | |
| `adb jdwp`, `adb forward tcp:8700 jdwp:<pid>` | a debugger for Java and Kotlin code |

The shell has `am`, `pm`, `input`, `settings`, `locksettings`, `dumpsys`, `screencap`, `screenrecord`, `uiautomator`, `wm`, `monkey`, `content`, `app_process`,
`service`, the usual file and text commands, and `ip`, `ifconfig`, `netstat`, `vmstat` and `getconf`. `ip` shows addresses, links and routes, and changes none.

`app_process` runs the `main` of a class from a JAR or APK with DEX code:

```bash
adb push tool.jar /data/local/tmp/
adb shell CLASSPATH=/data/local/tmp/tool.jar app_process / com.example.Tool first second
```

It does not work in a session of an app with 32-bit machine code.

These commands show what the app does in a state that is rare on your desk:

| Command | |
|---|---|
| `cmd deviceidle force-idle`, `unforce` | the device sleeps, so most alarms wait, and it wakes up again |
| `cmd notification allow_dnd <package>` | the app may switch Do not disturb on and off, as a person can allow in the settings |
| `cmd notification set_dnd priority`, `off` | Do not disturb is on or off |
| `dumpsys battery set level 5` | the battery is nearly empty |
| `cmd appops set <package> <operation> ignore` | an operation such as `CAMERA` gives nothing |

`screenrecord /sdcard/film.mp4` films the app in H.264, without sound, until Ctrl-C, `killall -INT screenrecord` or the time limit
of 180 seconds. `adb exec-out screenrecord --output-format=h264 -` gives the stream alone.

A window with `FLAG_SECURE` is black in both, as [on a phone](control.md#screens-that-an-app-protects).

`kill -3 <pid>` writes into the log what each thread of the app does. The same comes by itself when the app does not answer.

A debugger attaches to each process of an app, also when the app is not debuggable:

```bash
adb forward tcp:8700 jdwp:$(adb shell pidof com.example.notes)
jdb -attach localhost:8700
```

It can set breakpoints, go step by step, read and change variables and fields, call methods, and stop at exceptions. Code
of the app runs slower while it has a breakpoint or a step. The debugger cannot watch a field, exchange a class or leave a
method early. Guest code needs another debugger.

`adb install` ends the app and starts the new version with the same data. The new version needs the same package name and
signature as the app that you started. An older version needs `-d`, unless the app is debuggable. The new version runs until the
session ends. The next `bareapk run` starts the file that you name.

An APK with another package name comes beside the app and stays in the profile until `adb uninstall`. `adb shell am start -n` opens it.
Each of them has a process of its own, so a crash of one leaves the others open. All have the same user, so each can read the files
of the others. Start an app with its own `bareapk run` when it does not need the others.

While `adb` is connected, the home screen comes when the app ends, when it crashes, and when you go back from its first screen.
`adb shell am start` opens the app again. Without `adb`, the session ends with the app.

`adb shell am force-stop <package>` ends an app and shows the home screen. The device stays connected, and the app gets a new
process when you open it again. The programs that it has started end, too. `adb shell pm clear <package>` also erases its data.
Another app, or a tool that controls the app, goes on.

When the first app has only 32-bit machine code, all apps of the session share its process. A crash of one then ends the session, and
after `am force-stop` the threads of an app go on until they end by themselves.

## Tests

Install the package with the tests beside the app, and run them:

```sh
adb install app-debug-androidTest.apk
adb shell pm list instrumentation
adb shell am instrument -w com.example.notes.test/androidx.test.runner.AndroidJUnitRunner
```

`-e NAME VALUE` gives the tests an argument, for example `-e class com.example.notes.LoginTest`, and `-r` prints every value
for programs that read them. `-m` writes them as protobuf, which Android's own test tools and Maestro ask for. The app starts
again with the tests in its process. When they are done, it starts as before.

Tools that bring their own tests, and control the app from outside with `UiAutomation`, run beside the app, which goes on. [Appium](appium.md)
is one of them.
