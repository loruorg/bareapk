from __future__ import annotations

import os
import signal
import subprocess
import sys

from ._driver import own_program


def main() -> int:
    """The command `bareapk`: runs the program of this package with the same arguments."""
    program = own_program()
    if program is None:
        print("error: this package has no program for your computer. See https://bareapk.com/docs", file=sys.stderr)
        return 1
    command = [program, *sys.argv[1:]]
    if sys.platform != "win32":
        os.execv(program, command)
    # Ctrl+C also reaches the program, and it decides what that means.
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    return subprocess.call(command)
