import time
from typing import Any, Mapping

import pytest

from bareapk import App, BareApkError, Runtime


def test_input_and_views(app: App) -> None:
    app.tap("id=count")
    app.tap_at(100, 400)
    assert app.wait_for("class=Button").text == "Taps: 2"
    app.type_text("guava", selector="id=field")
    assert app.find("id=field")[0].text == "guava"
    assert [view.class_name for view in app.view_tree()[0].children][0] == "android.widget.TextView"
    app.swipe((10, 10), (10, 200), duration_ms=20)


def test_the_rest(app: App) -> None:
    assert app.screenshot().startswith(b"\x89PNG")
    # The size is in the header of the file.
    assert int.from_bytes(app.icon(size=64)[16:20], "big") == 64
    assert int.from_bytes(app.icon(size=64, shortcut="new")[16:20], "big") == 32
    assert app.info().package == "com.bareapk.test"
    assert app.get_clipboard() is None
    app.set_clipboard("copied")
    assert app.get_clipboard() == "copied"
    assert app.shell("echo").output == "echo\n"
    assert app.logs(limit=1)[0].message == "started"
    assert app.stats().threads == 1


def test_events_and_errors(app: App) -> None:
    with pytest.raises(BareApkError) as error:
        app.wait_for("text=Nothing", timeout_ms=50)
    assert error.value.kind == "timeout"
    app.stop()
    assert [event["event"] for event in app.events()] == ["started", "activity", "log", "first_frame", "ended"]
    with pytest.raises(BareApkError):
        app.info()


def test_many_apps(runtime: Runtime, apk: str) -> None:
    # A profile has one session at a time.
    apps = [runtime.start(apk, profile=str(number)) for number in range(5)]
    assert len({app.id for app in apps}) == 5


def test_what_needs_no_app(runtime: Runtime, apk: str) -> None:
    status = runtime.platform(abi="x86_64")
    assert (status.installed, status.reason, status.abis) == (False, "missing", [])
    assert runtime.cancel_setup() is False
    assert runtime.forget("/no/such.apk") is False
    for call in (lambda: runtime.inspect(apk, icon_size=48), lambda: runtime.setup(False)):
        with pytest.raises(BareApkError) as error:
            call()
        assert error.value.kind == "invalid_request"


def test_events_of_a_setup(runtime_with_platform: Runtime) -> None:
    runtime = runtime_with_platform
    kinds = []

    def note(event: Mapping[str, Any]) -> None:
        kinds.append(event["event"])
        # The callback can use the runtime.
        assert runtime.platform().installed

    status = runtime.setup(True, browser=False, on_event=note)
    assert kinds == ["prepare", "finished"]
    assert (status.installed, status.api, status.download_size, status.setup) == (True, 34, 0, None)


def test_a_driver_that_dies_leaves_no_process(runtime: Runtime) -> None:
    process = runtime._driver._process
    process.kill()
    end = time.monotonic() + 20
    # Only a wait sets this, and nobody here has asked for one.
    while process.returncode is None and time.monotonic() < end:
        time.sleep(0.02)
    assert process.returncode is not None
    with pytest.raises(BareApkError, match="has ended|is closed"):
        runtime._driver.ask("version", {})
