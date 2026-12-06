#!/usr/bin/env python3
"""Thin physical Kindle device lock entrypoint backed by `kindle-dev-kit`.

Delegates directly to `third_party/kindle-dev-kit/tools/device_lock.py`, which
acquires the shared kernel `flock(2)` lock on `/var/lib/kindle-physical/device.lock`
with cancellable `--wait` (zero busy-polling) and automatic release on process exit.
"""

from __future__ import annotations

from pathlib import Path
import sys

_KIT_TOOLS = Path(__file__).resolve().parents[1] / "third_party/kindle-dev-kit/tools"
if str(_KIT_TOOLS) not in sys.path:
    sys.path.insert(0, str(_KIT_TOOLS))

from device_lock import (  # noqa: E402
    DEFAULT_LOCK_PATH,
    DeviceBusy,
    DeviceLockError,
    main,
    operation_lock,
)

__all__ = [
    "DEFAULT_LOCK_PATH",
    "DeviceBusy",
    "DeviceLockError",
    "main",
    "operation_lock",
]

if __name__ == "__main__":
    raise SystemExit(main())
