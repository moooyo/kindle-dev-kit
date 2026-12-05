#!/usr/bin/env python3
"""Unit tests for tools/device_lock.py."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import device_lock  # noqa: E402


def _make_lock(root: Path) -> Path:
    lock_dir = root / "lockdir"
    lock_dir.mkdir(mode=0o700)
    os.chmod(lock_dir, 0o700)
    lock_file = lock_dir / "device.lock"
    lock_file.write_bytes(b"")
    os.chmod(lock_file, 0o600)
    return lock_file


class DeviceLockTests(unittest.TestCase):
    def test_exclusive_nonblocking_contention_and_release(self) -> None:
        uid = os.getuid()
        with tempfile.TemporaryDirectory() as tmp:
            lock_path = _make_lock(Path(tmp))
            with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                proc = subprocess.run(
                    [
                        sys.executable,
                        str(Path(device_lock.__file__).resolve()),
                        "--lock-path",
                        str(lock_path),
                        "--expected-uid",
                        str(uid),
                        "--",
                        sys.executable,
                        "-c",
                        "print('should-not-run')",
                    ],
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(proc.returncode, 75)
                self.assertIn("busy", proc.stderr.lower())

            # After context exit the lock is immediately acquirable again.
            proc2 = subprocess.run(
                [
                    sys.executable,
                    str(Path(device_lock.__file__).resolve()),
                    "--lock-path",
                    str(lock_path),
                    "--expected-uid",
                    str(uid),
                    "--",
                    sys.executable,
                    "-c",
                    "print('acquired')",
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(proc2.returncode, 0)
            self.assertEqual(proc2.stdout.strip(), "acquired")

    def test_rejects_wrong_permissions_and_hardlinks_and_symlinks(self) -> None:
        uid = os.getuid()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lock_path = _make_lock(root)

            os.chmod(lock_path, 0o644)
            with self.assertRaises(device_lock.DeviceLockError):
                with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                    pass
            os.chmod(lock_path, 0o600)

            hardlink = lock_path.parent / "extra.lock"
            os.link(lock_path, hardlink)
            with self.assertRaises(device_lock.DeviceLockError):
                with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                    pass
            hardlink.unlink()

            target = root / "real.lock"
            target.write_bytes(b"")
            os.chmod(target, 0o600)
            lock_path.unlink()
            lock_path.symlink_to(target)
            with self.assertRaises(device_lock.DeviceLockError):
                with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                    pass

    def test_child_subprocess_does_not_inherit_lock_fd(self) -> None:
        uid = os.getuid()
        with tempfile.TemporaryDirectory() as tmp:
            lock_path = _make_lock(Path(tmp))
            with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                # Spawn a detached child that sleeps briefly; if CLOEXEC works,
                # parent release immediately frees the lock even while child runs.
                child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(0.4)"])
            try:
                with device_lock.operation_lock(lock_path=lock_path, expected_uid=uid):
                    pass
            finally:
                child.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
