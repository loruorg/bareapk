from __future__ import annotations

import base64
import os
from typing import Any, Iterator, List, Mapping, Optional, Union

from ._driver import Driver, find_program
from ._generated import Actions, Methods, OnEvent, start_options


class App(Actions):
    """A running app. Leaving its ``with`` block stops it."""

    def __init__(self, driver: Driver, id: str) -> None:
        self._driver = driver
        self.id = id

    def _act(self, action: str, arguments: Mapping[str, Any]) -> Any:
        given = {name: value for name, value in arguments.items() if value is not None}
        result = self._driver.ask("act", {"app": self.id, "action": action, "arguments": given})
        return base64.b64decode(result["png"]) if isinstance(result, dict) and "png" in result else result

    def events(self) -> Iterator[Mapping[str, Any]]:
        """Events since the start, until the app ends. ``event["event"]`` is the kind."""
        events = self._driver.events(self.id)
        while True:
            event = events.get()
            if event is None:
                return
            yield event
            if event["event"] == "ended":
                return

    def stop(self) -> None:
        """Lets the app save its state and ends it."""
        self._driver.ask("stop", {"app": self.id})

    def __enter__(self) -> App:
        return self

    def __exit__(self, *_: object) -> None:
        if any(app["id"] == self.id for app in self._driver.ask("list", {})):
            self.stop()


class Runtime(Methods):
    """Starts apps. Leaving its ``with`` block stops all of them."""

    def __init__(
        self,
        *,
        program: Union[str, os.PathLike[str], None] = None,
        data: Union[str, os.PathLike[str], None] = None,
        image: Union[str, os.PathLike[str], None] = None,
        arguments: Optional[List[str]] = None,
    ) -> None:
        """
        ``program``: The `bareapk` program, when it is not in this package or on the PATH.
        ``data``: Folder for profiles and platform files, in place of the one of the user.
        ``image``: Platform folder, in place of an installed one.
        ``arguments``: More arguments for the program.
        """
        command = [os.fspath(program) if program is not None else find_program()]
        for name, folder in (("--data", data), ("--image", image)):
            if folder is not None:
                command += [name, os.fspath(folder)]
        self._driver = Driver([*command, *(arguments or []), "driver"])

    def start(self, apk: Union[str, os.PathLike[str]], **options: Any) -> App:
        """Starts an app and returns when it answers. The options are those of ``start_options``."""
        path = os.path.abspath(os.fspath(apk))
        return App(self._driver, self._driver.ask("start", start_options(path, **options))["id"])

    def _ask(self, method: str, arguments: Mapping[str, Any], on_event: Optional[OnEvent] = None) -> Any:
        given = {name: value for name, value in arguments.items() if value is not None}
        return self._driver.ask(method, given, on_event)

    def close(self) -> None:
        """Stops all apps."""
        self._driver.close()

    def __enter__(self) -> Runtime:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()
