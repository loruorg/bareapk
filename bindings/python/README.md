# BareAPK for Python

Run and automate Android apps on macOS, Windows and Linux without an emulator.

```sh
pip install bareapk
```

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

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
