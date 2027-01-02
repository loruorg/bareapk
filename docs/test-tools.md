---
title: Test tools
description: The test tools for Android that work with BareAPK, and how to start each of them.
order: 7.6
---

Tools that control a phone through `adb` find an app that has a port for it:

```sh
bareapk run pricegrab.apk --headless --adb 5555
adb connect 127.0.0.1:5555
```

| Tool | Use |
|---|---|
| [Appium](appium.md) | tests from outside the app, in many languages |
| [Maestro](appium.md#other-tools) | tests from outside, written as flows in YAML |
| [uiautomator2](#uiautomator2) | tests from outside, in Python |
| [`am instrument`](#am-instrument) | tests inside the app: Espresso, Jetpack Compose, UI Automator |
| [Test Orchestrator](#test-orchestrator) | the same tests, each in a process of its own |
| [scrcpy](#scrcpy) | a window for an app without one, and films |

## uiautomator2

```sh
pip install uiautomator2
```

```python
import uiautomator2

device = uiautomator2.connect("127.0.0.1:5555")
device(className="android.widget.EditText", instance=0).set_text("2.50")
device(className="android.widget.EditText", instance=1).set_text("500")
device.screenshot("offers.png")
```

## am instrument

Install the tests beside the app and start them:

```sh
adb install app-debug-androidTest.apk
adb shell am instrument -w com.example.notes.test/androidx.test.runner.AndroidJUnitRunner
```

[The page about adb](adb.md#tests) has the options.

## Test Orchestrator

Each test gets a new process, so a crash ends one test and the others go on. Install the two packages that Android's Test
Orchestrator consists of, beside the tests:

```sh
adb install -r -g --force-queryable orchestrator-1.5.1.apk
adb install -r -g --force-queryable test-services-1.6.0.apk
adb shell 'CLASSPATH=$(pm path androidx.test.services) app_process / androidx.test.services.shellexecutor.ShellMain \
  am instrument -w -e clearPackageData true \
  -e targetInstrumentation com.example.notes.test/androidx.test.runner.AndroidJUnitRunner \
  androidx.test.orchestrator/.AndroidTestOrchestrator'
```

With `clearPackageData` each test begins with an app that has no data.

## scrcpy

[scrcpy](https://github.com/Genymobile/scrcpy) opens a window for an app that runs with `--headless`:

```sh
scrcpy -s 127.0.0.1:5555
```

The mouse, the keyboard and the clipboard work in both directions. This films ten seconds:

```sh
scrcpy -s 127.0.0.1:5555 --no-window --no-audio --record=offers.mp4 --time-limit=10
```

The sound of the app comes too, as Opus, AAC or without compression (`--audio-codec=raw`). `--audio-codec=flac` and
`--audio-source=playback` do not work.

Windows with `FLAG_SECURE` are black, as on a phone.

## Limits

scrcpy, the Test Orchestrator and every other tool that starts a Java program with `app_process` need an app without 32-bit machine
code. For an app that has only such code, `app_process` prints the reason and ends.
