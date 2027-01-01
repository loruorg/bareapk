from __future__ import annotations

import itertools
import json
import queue
import shutil
import subprocess
import sys
import threading
from pathlib import Path
from typing import Any, Callable, Dict, List, Mapping, Optional


class BareApkError(Exception):
    """A request that failed. ``kind`` is for programs: ``not_found``, ``timeout``, ``ended`` and others."""

    def __init__(self, kind: str, message: str) -> None:
        super().__init__(message)
        self.kind = kind


PROGRAM = "bareapk.exe" if sys.platform == "win32" else "bareapk"


def own_program() -> Optional[str]:
    """The program in this package. A package without one is for a platform that has no wheel."""
    program = Path(__file__).with_name("bin") / PROGRAM
    return str(program) if program.is_file() else None


def find_program() -> str:
    """The program in this package, else the one on the PATH."""
    program = own_program() or shutil.which(PROGRAM)
    if program is None:
        raise BareApkError("not_found", "there is no `bareapk` program. Install it from https://bareapk.com/docs")
    return program


class Driver:
    """The `bareapk driver` process. It answers JSON lines, in any order."""

    def __init__(self, command: List[str]) -> None:
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        self._process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, creationflags=flags)
        self._numbers = itertools.count(1)
        self._lock = threading.Lock()
        self._waiting: Dict[int, queue.SimpleQueue[Mapping[str, Any]]] = {}
        self._events: Dict[str, queue.SimpleQueue[Optional[Mapping[str, Any]]]] = {}
        self._closed = False
        threading.Thread(target=self._read, daemon=True).start()

    def events(self, app: str) -> queue.SimpleQueue[Optional[Mapping[str, Any]]]:
        with self._lock:
            return self._events.setdefault(app, queue.SimpleQueue())

    def ask(
        self, method: str, params: Mapping[str, Any], on_event: Optional[Callable[[Mapping[str, Any]], None]] = None
    ) -> Any:
        number = next(self._numbers)
        messages: queue.SimpleQueue[Mapping[str, Any]] = queue.SimpleQueue()
        line = json.dumps({"id": number, "method": method, "params": params}) + "\n"
        with self._lock:
            if self._closed:
                raise BareApkError("ended", "the runtime is closed")
            self._waiting[number] = messages
            assert self._process.stdin is not None
            try:
                self._process.stdin.write(line.encode())
                self._process.stdin.flush()
            except OSError as error:
                raise BareApkError("ended", "the bareapk program has ended") from error
        while True:
            message = messages.get()
            if "error" in message:
                raise BareApkError(message["error"]["kind"], message["error"]["message"])
            if "event" not in message:
                return message["result"]
            # The callback runs here and not in the thread that reads, so it can use the runtime.
            if on_event is not None:
                on_event(message["event"])

    def _read(self) -> None:
        assert self._process.stdout is not None
        for line in self._process.stdout:
            message = json.loads(line)
            if "app" in message:
                self.events(message["app"]).put(message["event"])
                continue
            with self._lock:
                if "request" in message:
                    waiting = self._waiting.get(message["request"])
                else:
                    waiting = self._waiting.pop(message["id"], None)
            if waiting is not None:
                waiting.put(message)
        with self._lock:
            self._closed = True
            left, self._waiting = self._waiting, {}
            queues = list(self._events.values())
        for messages in left.values():
            messages.put({"error": {"kind": "ended", "message": "the bareapk program has ended"}})
        for events in queues:
            events.put(None)
        # Without this, a driver that ends by itself stays in the list of processes until somebody closes the runtime.
        self._process.wait()

    def close(self) -> None:
        with self._lock:
            self._closed = True
            assert self._process.stdin is not None
            self._process.stdin.close()
        self._process.wait()
