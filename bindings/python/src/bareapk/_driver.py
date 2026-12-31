from __future__ import annotations

import itertools
import json
import queue
import shutil
import subprocess
import sys
import threading
from concurrent.futures import Future
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional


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
        self._waiting: Dict[int, Future[Any]] = {}
        self._events: Dict[str, queue.SimpleQueue[Optional[Mapping[str, Any]]]] = {}
        self._closed = False
        threading.Thread(target=self._read, daemon=True).start()

    def events(self, app: str) -> queue.SimpleQueue[Optional[Mapping[str, Any]]]:
        with self._lock:
            return self._events.setdefault(app, queue.SimpleQueue())

    def ask(self, method: str, params: Mapping[str, Any]) -> Any:
        number = next(self._numbers)
        answer: Future[Any] = Future()
        line = json.dumps({"id": number, "method": method, "params": params}) + "\n"
        with self._lock:
            if self._closed:
                raise BareApkError("ended", "the runtime is closed")
            self._waiting[number] = answer
            assert self._process.stdin is not None
            try:
                self._process.stdin.write(line.encode())
                self._process.stdin.flush()
            except OSError as error:
                raise BareApkError("ended", "the bareapk program has ended") from error
        return answer.result()

    def _read(self) -> None:
        assert self._process.stdout is not None
        for line in self._process.stdout:
            message = json.loads(line)
            if "event" in message:
                self.events(message["app"]).put(message["event"])
                continue
            with self._lock:
                answer = self._waiting.pop(message["id"], None)
            if answer is None:
                continue
            if "error" in message:
                answer.set_exception(BareApkError(message["error"]["kind"], message["error"]["message"]))
            else:
                answer.set_result(message["result"])
        with self._lock:
            self._closed = True
            waiting, self._waiting = self._waiting, {}
            queues = list(self._events.values())
        for answer in waiting.values():
            answer.set_exception(BareApkError("ended", "the bareapk program has ended"))
        for events in queues:
            events.put(None)

    def close(self) -> None:
        with self._lock:
            self._closed = True
            assert self._process.stdin is not None
            self._process.stdin.close()
        self._process.wait()
