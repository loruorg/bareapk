"""The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`."""

import os
from pathlib import Path
from typing import Iterator, Optional

import pytest

from bareapk import App, Runtime

SUFFIX = ".exe" if os.name == "nt" else ""


@pytest.fixture
def apk(tmp_path: Path) -> str:
    path = tmp_path / "test.apk"
    path.touch()
    return str(path)


def open_runtime(data: Path, image: Optional[Path]) -> Runtime:
    target = Path(os.environ.get("CARGO_TARGET_DIR", Path(__file__).parents[3] / "target"), "debug")
    session = str(target / f"bareapk-test-session{SUFFIX}")
    return Runtime(
        program=target / f"bareapk{SUFFIX}", data=data, image=image, arguments=["--session-program", session]
    )


@pytest.fixture
def runtime(tmp_path: Path) -> Iterator[Runtime]:
    with open_runtime(tmp_path, tmp_path) as runtime:
        yield runtime


@pytest.fixture
def runtime_with_platform(tmp_path: Path) -> Iterator[Runtime]:
    """Its data folder has a platform without files, which is enough for a setup that finds nothing to do."""
    folder = tmp_path / "platforms" / "android-34"
    folder.mkdir(parents=True)
    (folder / "image.json").write_text(
        '{"version": 1, "rules": 1000, "api": 34, "release": "14", "abis": ["arm64-v8a"]}'
    )
    # On a Mac, a setup also looks for Vulkan.
    (tmp_path / "vulkan").mkdir()
    (tmp_path / "vulkan" / "libMoltenVK.dylib").touch()
    with open_runtime(tmp_path, None) as runtime:
        yield runtime


@pytest.fixture
def app(runtime: Runtime, apk: str) -> Iterator[App]:
    with runtime.start(apk, width=720, height=1280, density=320) as app:
        yield app
