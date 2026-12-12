#!/usr/bin/env python3
"""Keep a synthetic output active until its temporary Host closes stdin."""

import json
import os
from pathlib import Path
import sys


def main():
    root = Path(os.environ["PIULINK_TEST_VIRTUAL_DISPLAY_ROOT"]).resolve(strict=True)
    if root.parent != Path(__file__).resolve().parent:
        raise RuntimeError("The synthetic helper must use its isolated output inventory.")
    if sys.argv[1:] == ["--check"]:
        print('{"available":true}')
        return
    if len(sys.argv) != 5 or sys.argv[1] not in ("--create", "--create-multi"):
        raise RuntimeError("Invalid synthetic display command.")
    if sys.argv[1] == "--create-multi" and (root / "force-single-mode").exists():
        raise RuntimeError("The synthetic display only supports single-mode creation.")
    width, height, fps = map(int, sys.argv[2:])
    temporary = root / f"pending-{os.getpid()}"
    mode_state = root / f"mode-{os.getpid()}"
    output = None
    try:
        for index, identifier in enumerate(range(314159300, 314159304)):
            desired = root / f"virtual-{identifier}.json"
            temporary.write_text(json.dumps({"id": identifier, "width": width, "height": height, "fps": fps,
                                             "main": False, "x": 1920 + 3840 * index, "y": 0,
                                             "modeState": mode_state.name if sys.argv[1] == "--create-multi" else None}),
                                 encoding="utf-8")
            try:
                os.link(temporary, desired)
            except FileExistsError:
                continue
            output = desired
            print(f"READY {identifier}", flush=True)
            sys.stdin.buffer.read()
            return
        raise RuntimeError("Synthetic display limit reached.")
    finally:
        if temporary.exists():
            temporary.unlink()
        if output is not None:
            output.unlink()
        mode_state.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
