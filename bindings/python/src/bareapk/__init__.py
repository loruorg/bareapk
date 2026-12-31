"""Run and automate Android apps on macOS, Windows and Linux without an emulator.

from bareapk import Runtime

with Runtime() as runtime, runtime.start("notes.apk") as app:
    app.tap("text=New note")
    app.type_text("Buy guavas")
    app.screenshot()
"""

from ._driver import BareApkError
from ._runtime import App, Runtime
from ._types import (
    AppPackage,
    Bounds,
    Info,
    License,
    LogLine,
    Notification,
    OpenPort,
    PlatformStatus,
    ShellResult,
    Shortcut,
    Stats,
    View,
)

__all__ = [
    "App",
    "AppPackage",
    "BareApkError",
    "Bounds",
    "Info",
    "License",
    "LogLine",
    "Notification",
    "OpenPort",
    "PlatformStatus",
    "Runtime",
    "ShellResult",
    "Shortcut",
    "Stats",
    "View",
]
