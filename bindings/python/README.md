# BareAPK for Python

Run and automate Android apps on macOS, Windows and Linux without an emulator.

```sh
pip install bareapk
bareapk setup
```

The package brings the program for macOS, Windows and Linux. `setup` downloads about 700 MB of Android files from Google, once, after you
accept Google's license.

```python
from bareapk import Runtime

with Runtime() as runtime, runtime.start("notes.apk") as app:
    app.tap("text=New note")
    app.type_text("Buy guavas")
    app.wait_for("text=Buy guavas")
    open("notes.png", "wb").write(app.screenshot())
```

Each app is a process with its own data folder, so many apps can run at the same time. Several copies of one app each need a
profile of their own: `runtime.start(apk, profile="copy-1")`.

The interface can still change before version 1.0. Apps that need Google Play services or Play Integrity do not work.
[Compatibility](https://bareapk.com/compatibility) lists the tested apps.

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
