"""Puts the `bareapk` program into the wheel. The release passes its path and platform in BAREAPK_WHEEL_PROGRAM and
BAREAPK_WHEEL_PLATFORM. Without them the wheel has no program and works on every platform."""

import os
import shutil
from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface


class WheelHook(BuildHookInterface):  # type: ignore[type-arg]
    def initialize(self, version: str, build_data: "dict[str, Any]") -> None:
        program = os.environ.get("BAREAPK_WHEEL_PROGRAM")
        if not program:
            return
        folder = Path(self.root, "src", "bareapk", "bin")
        folder.mkdir(exist_ok=True)
        target = folder / Path(program).name
        shutil.copy2(program, target)
        target.chmod(0o755)
        # The licenses of what is in the program go with it.
        licenses = Path(program).with_name("THIRD-PARTY.txt")
        if licenses.is_file():
            shutil.copy2(licenses, folder)
        build_data["pure_python"] = False
        build_data["tag"] = f"py3-none-{os.environ['BAREAPK_WHEEL_PLATFORM']}"
