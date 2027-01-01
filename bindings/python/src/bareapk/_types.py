from __future__ import annotations

import base64
import dataclasses
from dataclasses import dataclass, field
from typing import Any, List, Mapping, Optional, Sequence, Type, TypeVar

T = TypeVar("T", bound="_Record")


class _Record:
    @classmethod
    def _read(cls: Type[T], data: Mapping[str, Any]) -> T:
        """Takes the fields that this version knows. A newer program can send more."""
        names = {item.name for item in dataclasses.fields(cls)}  # type: ignore[arg-type]
        return cls(**{name: value for name, value in data.items() if name in names})


@dataclass(frozen=True)
class Bounds(_Record):
    """A rectangle in pixels of the screen."""

    left: int
    top: int
    right: int
    bottom: int


@dataclass(frozen=True)
class View(_Record):
    """A view on the screen."""

    class_name: str
    bounds: Bounds
    id: Optional[str] = None
    text: Optional[str] = None
    hint: Optional[str] = None
    description: Optional[str] = None
    clickable: bool = False
    focusable: bool = False
    focused: bool = False
    enabled: bool = False
    checkable: bool = False
    checked: bool = False
    selected: bool = False
    scrollable: bool = False
    editable: bool = False
    password: bool = False
    children: List[View] = field(default_factory=list)

    @classmethod
    def _read(cls, data: Mapping[str, Any]) -> View:
        values = dict(data)
        values["class_name"] = values.pop("class")
        values["bounds"] = Bounds._read(values["bounds"])
        values["children"] = [cls._read(child) for child in values.get("children", [])]
        return super()._read(values)


@dataclass(frozen=True)
class OpenPort(_Record):
    """A server of an app. It has another port on the computer when a program had that of the app already."""

    app: int
    computer: int


@dataclass(frozen=True)
class Info(_Record):
    """State of an app."""

    package: str
    label: str
    version_name: str
    version_code: int
    width: int
    height: int
    density: int
    orientation: str
    paused: bool
    api_level: int
    activity: Optional[str] = None
    abi: Optional[str] = None
    adb: Optional[str] = None
    """Address for ``adb connect``, if the app was started with ``adb_port``."""
    start_image: bool = False
    """The app began with the start image of the platform, which makes its start faster."""
    app_image: bool = False
    """The app got its classes from the image that an earlier start of it left."""
    open_ports: List[OpenPort] = field(default_factory=list)
    """The servers of the app that others reach now."""
    is_secure: bool = False
    """The app wants no pictures of what is on its screen now."""

    @classmethod
    def _read(cls, data: Mapping[str, Any]) -> Info:
        ports = [OpenPort._read(port) for port in data.get("open_ports", [])]
        return super()._read({**data, "open_ports": ports})


@dataclass(frozen=True)
class Stats(_Record):
    """What an app uses."""

    memory_bytes: int
    resident_bytes: int
    java_heap_bytes: int
    cpu_ms: int
    uptime_ms: int
    frames: int
    janky_frames: int
    threads: int
    sound_gaps: int = 0
    """How often the sound broke off and went on, because the app or this computer was late."""


@dataclass(frozen=True)
class Notification(_Record):
    """A notification of an app."""

    id: int
    title: str
    text: str
    tag: Optional[str] = None
    channel: Optional[str] = None
    actions: Sequence[str] = ()
    """Labels of its buttons."""
    ongoing: bool = False
    """It stays until the app removes it."""


@dataclass(frozen=True)
class Shortcut(_Record):
    """Something that an app offers to open from outside."""

    id: str
    label: str
    long_label: Optional[str] = None
    """A longer name, for a place with more room."""


@dataclass(frozen=True)
class LogLine(_Record):
    """A line of the log."""

    time_ms: int
    level: str
    tag: str
    message: str
    thread: int


@dataclass(frozen=True)
class ShellResult(_Record):
    """Exit code and output of a shell command."""

    code: int
    output: str


@dataclass(frozen=True)
class AppPackage(_Record):
    """What an APK file is."""

    package: str
    label: str
    version_name: str
    version_code: int
    min_sdk: int
    target_sdk: int
    abis: Sequence[str] = ()
    """Processors that its machine code is for. It is empty when the app has no machine code."""
    permissions: Sequence[str] = ()
    main_activity: Optional[str] = None
    icon: Optional[bytes] = None
    """A PNG file. It is None without ``icon_size``, and when the resources are not enough to draw it."""
    signers: Sequence[str] = ()
    """The SHA-256 of each signing certificate. It is empty without a valid signature."""
    lineage: Sequence[str] = ()
    """The certificates that the maker used before, oldest first."""
    signature_error: Optional[str] = None
    """Why the signature is not valid."""

    @classmethod
    def _read(cls, data: Mapping[str, Any]) -> AppPackage:
        icon = data.get("icon")
        return super()._read({**data, "icon": None if icon is None else base64.b64decode(icon)})


@dataclass(frozen=True)
class PlatformStatus(_Record):
    """Whether apps can start."""

    installed: bool
    api: int
    abis: Sequence[str] = ()
    """Processor types whose libraries are there."""
    reason: Optional[str] = None
    """Why a setup is needed: ``missing``, ``incomplete``, ``outdated`` or ``missing_abi``."""
    message: Optional[str] = None
    """The same for people."""
    download_size: Optional[int] = None
    """Bytes that a setup downloads. It is None when Google's list could not be read."""
    setup: Optional[Mapping[str, Any]] = None
    """The last event of a setup that runs, or ``failed`` with the ``error`` of the last one."""
    browser: Optional[Mapping[str, Any]] = None
    """The browser that shows the web pages of apps: ``installed``, ``own`` for one that a setup got, ``version``, ``path``,
    ``reason`` (``missing``, ``outdated`` or ``unsupported``), ``message``, ``download_size`` and ``terms``."""


@dataclass(frozen=True)
class License(_Record):
    """Google's license for the platform files."""

    id: str
    text: str
