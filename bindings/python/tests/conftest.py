"""The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`."""

import os
from pathlib import Path
from typing import Iterator

import pytest

from bareapk import App, Runtime

SUFFIX = ".exe" if os.name == "nt" else ""


@pytest.fixture
def apk(tmp_path: Path) -> str:
    path = tmp_path / "test.apk"
    path.touch()
    return str(path)


@pytest.fixture
def runtime(tmp_path: Path) -> Iterator[Runtime]:
    target = Path(os.environ.get("CARGO_TARGET_DIR", Path(__file__).parents[3] / "target"), "debug")
    session = str(target / f"bareapk-test-session{SUFFIX}")
    with Runtime(
        program=target / f"bareapk{SUFFIX}", data=tmp_path, image=tmp_path, arguments=["--session-program", session]
    ) as runtime:
        yield runtime


@pytest.fixture
def app(runtime: Runtime, apk: str) -> Iterator[App]:
    with runtime.start(apk, width=720, height=1280, density=320) as app:
        yield app
