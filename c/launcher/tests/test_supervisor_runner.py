#!/usr/bin/env python3
"""End-to-end host tests for c/launcher/kindle_supervisor_runner over a mock D-Bus socket."""

from __future__ import annotations

import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest


def _align(buf: bytearray, alignment: int) -> None:
    while len(buf) % alignment != 0:
        buf.append(0)


def _dbus_str(buf: bytearray, text: str) -> None:
    raw = text.encode("utf-8")
    _align(buf, 4)
    buf.extend(struct.pack("<I", len(raw)))
    buf.extend(raw)
    buf.append(0)


def _hdr_field(buf: bytearray, code: int, sig: str, value: object) -> None:
    _align(buf, 8)
    buf.append(code)
    buf.append(len(sig))
    buf.extend(sig.encode("ascii"))
    buf.append(0)
    if sig == "u":
        _align(buf, 4)
        buf.extend(struct.pack("<I", int(value)))
    elif sig in ("s", "o"):
        _dbus_str(buf, str(value))
    elif sig == "g":
        raw = str(value).encode("ascii")
        buf.append(len(raw))
        buf.extend(raw)
        buf.append(0)
    else:
        raise ValueError(f"unsupported sig {sig}")


def encode_frame(
    mtype: int,
    serial: int,
    fields: list[tuple[int, str, object]],
    body: bytes = b"",
) -> bytes:
    arr = bytearray()
    for code, sig, val in fields:
        _hdr_field(arr, code, sig, val)
    hdr = bytearray(struct.pack("<BBBBIII", ord("l"), mtype, 0, 1, len(body), serial, len(arr)))
    hdr.extend(arr)
    _align(hdr, 8)
    hdr.extend(body)
    return bytes(hdr)


def read_exact(conn: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError("unexpected EOF")
        buf.extend(chunk)
    return bytes(buf)


def read_sasl_line(conn: socket.socket) -> bytes:
    buf = bytearray()
    while not buf.endswith(b"\r\n"):
        buf.extend(read_exact(conn, 1))
    return bytes(buf)


def read_dbus_call(conn: socket.socket) -> dict[str, object]:
    hdr = read_exact(conn, 16)
    endian, mtype, _flags, ver, body_len, serial, fields_len = struct.unpack("<BBBBIII", hdr)
    assert endian == ord("l") and ver == 1
    fields_padded = (fields_len + 7) & ~7
    payload = read_exact(conn, fields_padded + body_len)
    pos = 0
    meta: dict[str, object] = {"mtype": mtype, "serial": serial}
    while pos < fields_len:
        pos = (pos + 7) & ~7
        code = payload[pos]
        siglen = payload[pos + 1]
        vsig = chr(payload[pos + 2])
        pos += 2 + siglen + 1
        if vsig in ("s", "o"):
            pos = (pos + 3) & ~3
            slen = struct.unpack_from("<I", payload, pos)[0]
            pos += 4
            val = payload[pos : pos + slen].decode("utf-8")
            pos += slen + 1
            if code == 2:
                meta["interface"] = val
            elif code == 3:
                meta["member"] = val
            elif code == 6:
                meta["dest"] = val
        elif vsig == "g":
            slen = payload[pos]
            pos += 1
            meta["sig"] = payload[pos : pos + slen].decode("ascii")
            pos += slen + 1
        elif vsig == "u":
            pos = (pos + 3) & ~3
            pos += 4
    body = payload[fields_padded:]
    if meta.get("sig") == "s" and len(body) >= 5:
        slen = struct.unpack_from("<I", body, 0)[0]
        meta["arg_s"] = body[4 : 4 + slen].decode("utf-8")
    return meta


def encode_lipc_str_reply(serial: int, reply_serial: int, value: str) -> bytes:
    body = bytearray()
    body.extend(struct.pack("<I", 0))
    _dbus_str(body, value)
    return encode_frame(
        2,
        serial,
        [(5, "u", reply_serial), (8, "g", "us")],
        bytes(body),
    )


def encode_power_signal(serial: int, member: str) -> bytes:
    return encode_frame(
        4,
        serial,
        [
            (1, "o", "/com/lab126/powerd"),
            (2, "s", "com.lab126.powerd"),
            (3, "s", member),
        ],
    )


class MockKindleDBus:
    """Minimal mock D-Bus server supporting AddMatch, LIPC GetStr, and pushed power signals."""

    def __init__(self, sock_path: Path) -> None:
        self.sock_path = sock_path
        self._srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._srv.bind(str(sock_path))
        self._srv.listen(4)
        self._srv.settimeout(0.2)
        self._stop = threading.Event()
        self._client_ready = threading.Event()
        self._conn: socket.socket | None = None
        self._send_lock = threading.Lock()
        self._serial = 100
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()

    def _next_serial(self) -> int:
        self._serial += 1
        return self._serial

    def wait_connected(self, timeout: float = 5.0) -> bool:
        return self._client_ready.wait(timeout)

    def send_power_signal(self, member: str) -> None:
        assert self._conn is not None
        with self._send_lock:
            frame = encode_power_signal(self._next_serial(), member)
            self._conn.sendall(frame)

    def _run(self) -> None:
        try:
            while not self._stop.is_set():
                try:
                    conn, _ = self._srv.accept()
                except socket.timeout:
                    continue
                self._conn = conn
                self._serve_client(conn)
                break
        finally:
            self._srv.close()

    def _serve_client(self, conn: socket.socket) -> None:
        try:
            assert read_exact(conn, 1) == b"\x00"
            while True:
                line = read_sasl_line(conn)
                if line.startswith(b"AUTH"):
                    conn.sendall(b"OK 0123456789abcdef\r\n")
                elif line.startswith(b"BEGIN"):
                    break
                else:
                    conn.sendall(b"ERROR\r\n")

            lipc_replies = {
                "getloadStr": "screensaver usb",
                "getepdcModeStr": "Y8",
                "getaccelerometerStr": "U",
                "getstateStr": "active",
            }
            while not self._stop.is_set():
                call = read_dbus_call(conn)
                member = str(call.get("member", ""))
                serial = int(call["serial"])
                with self._send_lock:
                    if member == "Hello":
                        body = bytearray()
                        _dbus_str(body, ":1.1")
                        conn.sendall(
                            encode_frame(
                                2,
                                self._next_serial(),
                                [(5, "u", serial), (8, "g", "s")],
                                bytes(body),
                            )
                        )
                    elif member == "AddMatch":
                        conn.sendall(encode_frame(2, self._next_serial(), [(5, "u", serial)]))
                        self._client_ready.set()
                    elif member in lipc_replies:
                        conn.sendall(
                            encode_lipc_str_reply(
                                self._next_serial(), serial, lipc_replies[member]
                            )
                        )
                    else:
                        conn.sendall(encode_frame(2, self._next_serial(), [(5, "u", serial)]))
        except (EOFError, OSError):
            pass
        finally:
            conn.close()

    def close(self) -> None:
        self._stop.set()
        if self._conn is not None:
            try:
                self._conn.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                self._conn.close()
            except OSError:
                pass
        try:
            self._srv.close()
        except OSError:
            pass
        self._thread.join(timeout=2.0)


MOCK_APP_SCRIPT = r"""#!/usr/bin/env python3
import os, signal, sys, time
from pathlib import Path

scenario = sys.argv[1]
log_path = Path(sys.argv[2])
lock_dir = Path(os.environ["KINDLE_SUP_DIR"])
gen = os.environ["KINDLE_SUP_GEN"]
nonce = os.environ["KINDLE_SUP_NONCE"]
mode = os.environ["KINDLE_SUP_MODE"]

def append(msg: str) -> None:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(msg + "\n")

def write_rec(name: str, line: str) -> None:
    tmp = lock_dir / f".{name}.tmp.{os.getpid()}"
    tmp.write_text(line + "\n", encoding="utf-8")
    os.chmod(tmp, 0o600)
    os.replace(tmp, lock_dir / name)

append(f"start mode={mode} pid={os.getpid()}")
snap = (lock_dir / "native-snapshot").read_text(encoding="utf-8").strip()
append(f"native-snapshot={snap}")
write_rec("lifecycle-ready", f"{gen} {nonce} framebuffer8")

if scenario == "ordinary":
    write_rec("ordinary-exit", f"{gen} {nonce} {os.getpid()}")
    sys.exit(0)

if scenario == "timeout_then_resume":
    if mode == "resume":
        append("resumed-cold-ok")
        write_rec("ordinary-exit", f"{gen} {nonce} {os.getpid()}")
        sys.exit(0)
    # Ignore SIGUSR1 to force suspend timeout + cold restart on wake.
    signal.signal(signal.SIGUSR1, lambda *_: append("ignored-sigusr1"))
    while True:
        time.sleep(0.05)

if scenario == "usb_exit":
    def on_term(*_):
        append("got-sigterm")
        sys.exit(0)
    signal.signal(signal.SIGTERM, on_term)
    while True:
        time.sleep(0.05)

# scenario == "sleep_wake"
pending = {"suspend": False, "resume": False}
signal.signal(signal.SIGUSR1, lambda *_: pending.__setitem__("suspend", True))
signal.signal(signal.SIGUSR2, lambda *_: pending.__setitem__("resume", True))

while True:
    if pending["suspend"]:
        pending["suspend"] = False
        req = (lock_dir / "sleep-request").read_text(encoding="utf-8").strip()
        parts = req.split()
        cycle, allow_cover = parts[2], parts[3]
        append(f"sleep-req cycle={cycle} allow_cover={allow_cover}")
        write_rec("sleep-ack", f"{gen} {nonce} {cycle} {allow_cover} ok")
    if pending["resume"]:
        pending["resume"] = False
        wreq = (lock_dir / "wake-request").read_text(encoding="utf-8").strip()
        cycle = wreq.split()[2]
        wsnap = (lock_dir / "wake-snapshot").read_text(encoding="utf-8").strip()
        append(f"wake-req cycle={cycle} snap={wsnap}")
        write_rec("wake-ack", f"{gen} {nonce} {cycle} ok")
        write_rec("ordinary-exit", f"{gen} {nonce} {os.getpid()}")
        sys.exit(0)
    time.sleep(0.01)
"""


def wait_for_log(log_path: Path, needle: str, timeout: float = 5.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if log_path.exists():
            text = log_path.read_text(encoding="utf-8")
            if needle in text:
                return text
        time.sleep(0.02)
    text = log_path.read_text(encoding="utf-8") if log_path.exists() else "<missing>"
    raise AssertionError(f"timed out waiting for {needle!r}; log was:\n{text}")


class SupervisorRunnerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.cli = os.environ.get("KINDLE_SUP_RUNNER_TEST_CLI")
        if not self.cli:
            self.skipTest("KINDLE_SUP_RUNNER_TEST_CLI not set")
        self.tmp = Path(tempfile.mkdtemp(prefix="kindle-sup-test-"))
        self.app_script = self.tmp / "mock_app.py"
        self.app_script.write_text(MOCK_APP_SCRIPT, encoding="utf-8")
        os.chmod(self.app_script, stat.S_IRWXU)

    def tearDown(self) -> None:
        for child in sorted(self.tmp.rglob("*"), reverse=True):
            try:
                if child.is_dir():
                    child.rmdir()
                else:
                    child.unlink()
            except OSError:
                pass
        try:
            self.tmp.rmdir()
        except OSError:
            pass

    def test_ordinary_startup_snapshot_and_exit(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "app.log"
        dbus = MockKindleDBus(sock)
        try:
            res = subprocess.run(
                [
                    self.cli,
                    "--lock-dir", str(lock_dir),
                    "--dbus-socket", str(sock),
                    "--exe", sys.executable,
                    "--", sys.executable, str(self.app_script), "ordinary", str(log_path),
                ],
                timeout=10,
                check=False,
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(lock_dir.exists())
            log = log_path.read_text(encoding="utf-8")
            self.assertIn("start mode=normal", log)
            self.assertIn("Y8 FIXED 0", log)
        finally:
            dbus.close()

    def test_cover_sleep_sigstop_and_wake_calibrated_roundtrip(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "app.log"
        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--exe", sys.executable,
                "--wake-retry-ms", "150",
                "--", sys.executable, str(self.app_script), "sleep_wake", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "start mode=normal")
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "sleep-req cycle=1 allow_cover=1")
            time.sleep(0.1)
            dbus.send_power_signal("exitingScreenSaver")
            log = wait_for_log(log_path, "wake-req cycle=1")
            self.assertIn("FRAMEBUFFER CALIBRATED 0", log)
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()

    def test_suspend_timeout_falls_back_to_cold_resume(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "app.log"
        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--exe", sys.executable,
                "--suspend-timeout-ms", "250",
                "--", sys.executable, str(self.app_script), "timeout_then_resume", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "start mode=normal")
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "ignored-sigusr1")
            time.sleep(0.4)
            dbus.send_power_signal("exitingScreenSaver")
            log = wait_for_log(log_path, "resumed-cold-ok")
            self.assertIn("start mode=resume", log)
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()

    def test_usb_configured_cleanly_shuts_down(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "app.log"
        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--exe", sys.executable,
                "--", sys.executable, str(self.app_script), "usb_exit", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "start mode=normal")
            dbus.send_power_signal("usbConfigured")
            wait_for_log(log_path, "got-sigterm")
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()


if __name__ == "__main__":
    unittest.main()
