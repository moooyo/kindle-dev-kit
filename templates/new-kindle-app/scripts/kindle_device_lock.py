#!/usr/bin/env python3
"""Canonical cross-project physical Kindle lock CLI wrapper.

Delegates to `/usr/local/lib/kindle-physical/device_lock.py`
(`/var/lib/kindle-physical/device.lock`) on `test-env` (falling back to
`third_party/kindle-dev-kit/tools/device_lock.py` during host tests).
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import importlib.util
from pathlib import Path
import subprocess
import time
from typing import Iterator

CANONICAL_LOCK_MODULE = Path("/usr/local/lib/kindle-physical/device_lock.py")
SHARED_DEV_KIT_LOCK_MODULE = (
    Path(__file__).resolve().parents[1] / "third_party/kindle-dev-kit/tools/device_lock.py"
)


def _load_canonical_module():
    module_path = (
        CANONICAL_LOCK_MODULE if CANONICAL_LOCK_MODULE.is_file() else SHARED_DEV_KIT_LOCK_MODULE
    )
    if not module_path.is_file():
        raise RuntimeError(
            f"Canonical physical Kindle lock module missing: {CANONICAL_LOCK_MODULE} "
            f"(fallback {SHARED_DEV_KIT_LOCK_MODULE} also missing)"
        )
    spec = importlib.util.spec_from_file_location("kindle_physical_device_lock", module_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Unable to load {module_path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@contextmanager
def physical_kindle_lock(wait_seconds: float = 0.0, poll_interval: float = 1.0) -> Iterator[None]:
    module = _load_canonical_module()
    deadline = time.monotonic() + max(0.0, wait_seconds)
    while True:
        try:
            with module.operation_lock():
                yield
                return
        except module.DeviceBusy:
            remaining = deadline - time.monotonic()
            if remaining <= 0.0:
                raise
            time.sleep(min(poll_interval, remaining))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wait-seconds", type=float, default=0.0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    cmd = list(args.command)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("Provide a command to run under the physical Kindle lock after --")
    with physical_kindle_lock(wait_seconds=args.wait_seconds):
        return subprocess.run(cmd, check=False).returncode


if __name__ == "__main__":
    raise SystemExit(main())
