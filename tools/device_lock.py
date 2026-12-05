#!/usr/bin/env python3
"""Canonical cross-project OS-level exclusive lock for physical Kindle operations.

Production callers use the default lock path (`/var/lib/kindle-physical/device.lock`)
owned by root (`uid == 0`, directory `0o700`, lock file `0o600`, single link).
The lock is held by the operator process via `fcntl.flock(LOCK_EX)` and released
automatically by the kernel when the process exits.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import stat
import subprocess
import sys
import threading


DEFAULT_LOCK_PATH = Path("/var/lib/kindle-physical/device.lock")
_fork_guard = threading.Lock()
_open_locks: set[int] = set()


class DeviceBusy(RuntimeError):
    """The physical Kindle operation lock is already owned."""


class DeviceLockError(RuntimeError):
    """The canonical lock could not be opened or verified."""


def _after_fork_in_child() -> None:
    # Do not unlock the parent's shared open file description from the child.
    for fd in list(_open_locks):
        try:
            os.close(fd)
        except OSError:
            pass
    _open_locks.clear()
    _fork_guard.release()


if hasattr(os, "register_at_fork"):
    os.register_at_fork(
        before=_fork_guard.acquire,
        after_in_parent=_fork_guard.release,
        after_in_child=_after_fork_in_child,
    )


def _identity(info: os.stat_result, kind: int, mode: int, expected_uid: int) -> tuple[int, int]:
    if (
        stat.S_IFMT(info.st_mode) != kind
        or stat.S_IMODE(info.st_mode) != mode
        or info.st_uid != expected_uid
        or (kind == stat.S_IFREG and info.st_nlink != 1)
    ):
        raise DeviceLockError("Unexpected physical Kindle lock type, owner, mode, or link count")
    return info.st_dev, info.st_ino


def _verify(lock_path: Path, directory: int, fd: int, expected_uid: int) -> None:
    parent = _identity(os.fstat(directory), stat.S_IFDIR, 0o700, expected_uid)
    named_parent = _identity(
        os.stat(lock_path.parent, follow_symlinks=False),
        stat.S_IFDIR,
        0o700,
        expected_uid,
    )
    opened = _identity(os.fstat(fd), stat.S_IFREG, 0o600, expected_uid)
    named = _identity(
        os.stat(lock_path.name, dir_fd=directory, follow_symlinks=False),
        stat.S_IFREG,
        0o600,
        expected_uid,
    )
    if parent != named_parent or opened != named:
        raise DeviceLockError("Physical Kindle lock directory or file identity changed")


@contextmanager
def operation_lock(
    *,
    lock_path: Path = DEFAULT_LOCK_PATH,
    expected_uid: int = 0,
    wait: bool = False,
):
    """Acquire the exclusive physical Kindle lock for one continuous operation batch.

    By default acquisition is non-blocking and raises `DeviceBusy` immediately if
    another operator holds the lock. Pass `wait=True` to wait cancellably inside
    the kernel `flock(2)` syscall without busy-polling.
    """
    pid = os.getpid()
    fd: int | None = None
    try:
        try:
            directory = os.open(
                lock_path.parent,
                os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
            )
            try:
                _identity(os.fstat(directory), stat.S_IFDIR, 0o700, expected_uid)
                with _fork_guard:
                    fd = os.open(
                        lock_path.name,
                        os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC,
                        dir_fd=directory,
                    )
                    _open_locks.add(fd)
                _verify(lock_path, directory, fd, expected_uid)
                flags = fcntl.LOCK_EX if wait else (fcntl.LOCK_EX | fcntl.LOCK_NB)
                try:
                    fcntl.flock(fd, flags)
                except BlockingIOError:
                    raise DeviceBusy("Physical Kindle is busy; no device operation started") from None
                _verify(lock_path, directory, fd, expected_uid)
            finally:
                os.close(directory)
        except OSError as error:
            raise DeviceLockError("Physical Kindle operation lock is unavailable") from error
        yield
    finally:
        # A Python fork closes its inherited copy above; only the owner may
        # close this fd here. CLOEXEC protects non-Python transport execs.
        if fd is not None and os.getpid() == pid:
            with _fork_guard:
                _open_locks.discard(fd)
                os.close(fd)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run a command under the physical Kindle device lock.")
    parser.add_argument("--wait", action="store_true", help="Wait cancellably in flock(2) if busy")
    parser.add_argument("--lock-path", type=Path, default=DEFAULT_LOCK_PATH)
    parser.add_argument("--expected-uid", type=int, default=0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    cmd = list(args.command)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("A command to run under the lock is required (pass `-- <command>`)")
    try:
        with operation_lock(lock_path=args.lock_path, expected_uid=args.expected_uid, wait=args.wait):
            return subprocess.call(cmd)
    except DeviceBusy as exc:
        print(f"kindle-device-lock: {exc}", file=sys.stderr)
        return 75
    except DeviceLockError as exc:
        print(f"kindle-device-lock: {exc}", file=sys.stderr)
        return 70


if __name__ == "__main__":
    raise SystemExit(main())
