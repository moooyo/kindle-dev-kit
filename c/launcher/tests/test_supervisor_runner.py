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


def _dbus_variant_str(text: str) -> bytes:
    buf = bytearray()
    buf.append(1)
    buf.extend(b"s\x00")
    _dbus_str(buf, text)
    return bytes(buf)


def _read_dbus_str(body: bytes, pos: int) -> tuple[str, int]:
    pos = (pos + 3) & ~3
    slen = struct.unpack_from("<I", body, pos)[0]
    pos += 4
    val = body[pos : pos + slen].decode("utf-8")
    assert body[pos + slen] == 0
    return val, pos + slen + 1


def _read_dbus_str_array(body: bytes, pos: int) -> tuple[list[str], int]:
    pos = (pos + 3) & ~3
    arr_len = struct.unpack_from("<I", body, pos)[0]
    pos += 4
    end = pos + arr_len
    items: list[str] = []
    while pos < end:
        s, pos = _read_dbus_str(body, pos)
        items.append(s)
    assert pos == end
    return items, pos


def read_dbus_call(conn: socket.socket) -> dict[str, object]:
    hdr = read_exact(conn, 16)
    endian, mtype, _flags, ver, body_len, serial, fields_len = struct.unpack("<BBBBIII", hdr)
    assert endian == ord("l") and ver == 1
    fields_padded = (fields_len + 7) & ~7
    payload = read_exact(conn, fields_padded + body_len)
    pos = 0
    meta: dict[str, object] = {"mtype": mtype, "serial": serial, "sig": ""}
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
            if code == 1:
                meta["path"] = val
            elif code == 2:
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
    sig = str(meta["sig"])
    if sig == "s" and len(body) >= 5:
        meta["arg_s"], _ = _read_dbus_str(body, 0)
    elif sig == "ss":
        s0, p = _read_dbus_str(body, 0)
        s1, _ = _read_dbus_str(body, p)
        meta["arg_ss"] = (s0, s1)
    elif sig == "as":
        meta["arg_as"], _ = _read_dbus_str_array(body, 0)
    elif sig == "b":
        meta["arg_b"] = struct.unpack_from("<I", body, 0)[0] != 0
    elif sig == "asb":
        arr, p = _read_dbus_str_array(body, 0)
        p = (p + 3) & ~3
        bval = struct.unpack_from("<I", body, p)[0] != 0
        meta["arg_asb"] = (arr, bval)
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


class MockUpstartDBus:
    """Mock peer-to-peer Upstart 0.6 D-Bus server managing the `statusbar` job."""

    def __init__(self, sock_path: Path, initial_running: bool = True) -> None:
        self.sock_path = sock_path
        self.running = initial_running
        self.events: list[str] = []
        self.errors: list[BaseException] = []
        self._srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._srv.bind(str(sock_path))
        self._srv.listen(4)
        self._srv.settimeout(0.1)
        self._stop = threading.Event()
        self._serial = 500
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()

    def _next_serial(self) -> int:
        self._serial += 1
        return self._serial

    def _run(self) -> None:
        try:
            while not self._stop.is_set():
                try:
                    conn, _ = self._srv.accept()
                except socket.timeout:
                    continue
                except OSError:
                    break
                with conn:
                    self._serve_client(conn)
        finally:
            try:
                self._srv.close()
            except OSError:
                pass

    def _serve_client(self, conn: socket.socket) -> None:
        try:
            assert read_exact(conn, 1) == b"\x00"
            assert read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
            conn.sendall(b"OK upstartguid01\r\n")
            assert read_sasl_line(conn) == b"BEGIN\r\n"

            while not self._stop.is_set():
                call = read_dbus_call(conn)
                iface = call.get("interface")
                member = call.get("member")
                path = call.get("path")
                ser = int(call["serial"])

                if iface == "com.ubuntu.Upstart0_6" and member == "GetJobByName":
                    assert path == "/com/ubuntu/Upstart"
                    assert call["arg_s"] == "statusbar"
                    body = bytearray()
                    _dbus_str(body, "/com/ubuntu/Upstart/jobs/statusbar")
                    conn.sendall(
                        encode_frame(
                            2,
                            self._next_serial(),
                            [(5, "u", ser), (8, "g", "o")],
                            bytes(body),
                        )
                    )
                elif iface == "com.ubuntu.Upstart0_6.Job" and member == "GetInstanceByName":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar"
                    assert call["arg_s"] == ""
                    if not self.running:
                        self.events.append("status:waiting")
                        conn.sendall(
                            encode_frame(
                                3,
                                self._next_serial(),
                                [
                                    (4, "s", "com.ubuntu.Upstart0_6.Error.UnknownInstance"),
                                    (5, "u", ser),
                                ],
                            )
                        )
                    else:
                        body = bytearray()
                        _dbus_str(body, "/com/ubuntu/Upstart/jobs/statusbar/_")
                        conn.sendall(
                            encode_frame(
                                2,
                                self._next_serial(),
                                [(5, "u", ser), (8, "g", "o")],
                                bytes(body),
                            )
                        )
                elif iface == "org.freedesktop.DBus.Properties" and member == "Get":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar/_"
                    assert call["arg_ss"] == ("com.ubuntu.Upstart0_6.Instance", "state")
                    val = "running" if self.running else "waiting"
                    self.events.append(f"status:{val}")
                    conn.sendall(
                        encode_frame(
                            2,
                            self._next_serial(),
                            [(5, "u", ser), (8, "g", "v")],
                            _dbus_variant_str(val),
                        )
                    )
                elif iface == "com.ubuntu.Upstart0_6.Instance" and member == "Stop":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar/_"
                    wait_flag = bool(call["arg_b"])
                    self.running = False
                    self.events.append(f"stop:wait={wait_flag}")
                    conn.sendall(encode_frame(2, self._next_serial(), [(5, "u", ser)]))
                elif iface == "com.ubuntu.Upstart0_6.Job" and member == "Start":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar"
                    env_arr, wait_flag = call["arg_asb"]  # type: ignore[misc]
                    assert env_arr == []
                    self.running = True
                    self.events.append(f"start:wait={wait_flag}")
                    body = bytearray()
                    _dbus_str(body, "/com/ubuntu/Upstart/jobs/statusbar/_")
                    conn.sendall(
                        encode_frame(
                            2,
                            self._next_serial(),
                            [(5, "u", ser), (8, "g", "o")],
                            bytes(body),
                        )
                    )
                else:
                    raise AssertionError(f"unexpected Upstart call: {call}")
        except EOFError:
            pass
        except BaseException as exc:  # noqa: BLE001
            self.errors.append(exc)

    def close(self) -> None:
        self._stop.set()
        try:
            self._srv.close()
        except OSError:
            pass
        self._thread.join(timeout=2.0)


MOCK_IPC_APP_SCRIPT = r"""#!/usr/bin/env python3
import os, socket, struct, sys, time
from pathlib import Path

scenario = sys.argv[1]
log_path = Path(sys.argv[2])

def append(msg: str) -> None:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(msg + "\n")
        f.flush()

raw_fd = os.environ.get("KINDLE_SUP_IPC_FD")
if scenario == "no_ipc_check":
    append(f"ipc_fd={raw_fd}")
    sys.exit(0)

assert raw_fd is not None and raw_fd.isdigit(), f"missing KINDLE_SUP_IPC_FD: {raw_fd!r}"
sock = socket.socket(fileno=int(raw_fd))
sock.settimeout(5.0)

def encode_msg(mtype: int, flags: int, gen: int, cycle: int = 0, payload: bytes = b"") -> bytes:
    return struct.pack("<4sBBHQQHH", b"KIPC", 1, mtype, flags, gen, cycle, len(payload), 0) + payload

def recv_msg():
    if sys.platform.startswith("linux"):
        data = sock.recv(284)
        if not data:
            return None
        hdr = data[:28]
        magic, ver, mtype, flags, gen, cycle, plen, res = struct.unpack("<4sBBHQQHH", hdr)
        assert magic == b"KIPC" and ver == 1 and res == 0
        payload = data[28:]
        assert len(payload) == plen
        return (mtype, flags, gen, cycle, payload)
    hdr = bytearray()
    while len(hdr) < 28:
        chunk = sock.recv(28 - len(hdr))
        if not chunk:
            return None
        hdr.extend(chunk)
    magic, ver, mtype, flags, gen, cycle, plen, res = struct.unpack("<4sBBHQQHH", hdr)
    assert magic == b"KIPC" and ver == 1 and res == 0
    payload = bytearray()
    while len(payload) < plen:
        chunk = sock.recv(plen - len(payload))
        if not chunk:
            return None
        payload.extend(chunk)
    return (mtype, flags, gen, cycle, bytes(payload))

# 1. HELLO_SNAPSHOT (type 1)
mtype, flags, gen, cycle, payload = recv_msg()
assert mtype == 1, f"expected HELLO_SNAPSHOT, got {mtype}"
epdc = flags & 0x0003
portrait = (flags & 0x001C) >> 2
fb_rot = (flags & 0x0060) >> 5
lmode = (flags & 0x0180) >> 7
wait_display = (flags & 0x4000) != 0
append(f"hello gen={gen} epdc={epdc} portrait={portrait} rot={fb_rot} mode={lmode} wait={int(wait_display)}")

# 2. DISPLAY_READY (type 2) if wait_display was requested
if wait_display:
    mtype, flags, dgen, _, _ = recv_msg()
    assert mtype == 2 and dgen == gen, f"expected DISPLAY_READY, got {mtype} gen={dgen}"
    append(f"display-ready gen={dgen}")

# 3. LIFECYCLE_READY (type 3, FRAMEBUFFER8_CAP = 0x2000)
sock.sendall(encode_msg(3, 0x2000, gen))
append("lifecycle-ready-sent")

if scenario == "ipc_crash":
    # Crash abruptly without sending ORDINARY_EXIT so supervisor detects POLLHUP immediately.
    append("crashing-now")
    os._exit(42)

# scenario == "ipc_sleep_wake": Do NOT install SIGUSR1/SIGUSR2 handlers; pure KIPC!
mtype, flags, sgen, scycle, _ = recv_msg()
assert mtype == 4 and sgen == gen, f"expected SLEEP_REQ, got {mtype}"
allow_cover = 1 if (flags & 0x1000) else 0
t_sleep = time.monotonic()
append(f"sleep-req cycle={scycle} allow_cover={allow_cover}")
# Log before sending SLEEP_ACK since the supervisor may immediately SIGSTOP us on receipt.
append("sleep-ack-sent")
# Reply SLEEP_ACK (type 5, COVER_PRESENTED=0x0800 | OK=0x0400)
sock.sendall(encode_msg(5, 0x0C00 if allow_cover else 0x0400, gen, scycle))

mtype, flags, wgen, wcycle, _ = recv_msg()
assert mtype == 6 and wgen == gen and wcycle == scycle, f"expected WAKE_REQ, got {mtype}"
w_epdc = flags & 0x0003
w_portrait = (flags & 0x001C) >> 2
w_rot = (flags & 0x0060) >> 5
append(f"wake-req cycle={wcycle} epdc={w_epdc} portrait={w_portrait} rot={w_rot}")
# Reply WAKE_ACK (type 7, OK=0x0400)
sock.sendall(encode_msg(7, 0x0400, gen, wcycle))
append("wake-ack-sent")

# Send ORDINARY_EXIT (type 8) with 4-byte LE PID payload.
sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
append("ordinary-exit-sent")
sock.close()
sys.exit(0)
"""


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


def wait_for_log(
    log_path: Path,
    needle: str,
    timeout: float = 5.0,
    poll_interval: float = 0.02,
) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if log_path.exists():
            text = log_path.read_text(encoding="utf-8")
            if needle in text:
                return text
        time.sleep(poll_interval)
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
        self.ipc_app_script = self.tmp / "mock_ipc_app.py"
        self.ipc_app_script.write_text(MOCK_IPC_APP_SCRIPT, encoding="utf-8")
        os.chmod(self.ipc_app_script, stat.S_IRWXU)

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

    def test_upstart_dbus_and_seqpacket_ipc_full_lifecycle(self) -> None:
        dbus_sock = self.tmp / "dbus.sock"
        upstart_sock = self.tmp / "upstart.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "ipc.log"
        dbus = MockKindleDBus(dbus_sock)
        upstart = MockUpstartDBus(upstart_sock, initial_running=True)
        # Empty PATH proves zero `status`/`stop`/`start` shell subprocesses can run.
        clean_env = {"PATH": ""}
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(dbus_sock),
                "--upstart-socket", str(upstart_sock),
                "--wait-display-ready",
                "--exe", sys.executable,
                "--", sys.executable, str(self.ipc_app_script), "ipc_sleep_wake", str(log_path),
            ],
            env=clean_env,
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent", poll_interval=0.002)

            # Statusbar must have been stopped and verified via direct Upstart D-Bus.
            self.assertEqual(upstart.errors, [])
            self.assertFalse(upstart.running)
            self.assertEqual(
                upstart.events,
                ["status:running", "stop:wait=True", "status:waiting"],
            )

            # Event-driven SLEEP_REQ -> SLEEP_ACK roundtrip with zero 20ms polling.
            t_sleep0 = time.monotonic()
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "sleep-ack-sent", poll_interval=0.002)
            sleep_ms = (time.monotonic() - t_sleep0) * 1000.0
            self.assertLess(sleep_ms, 50.0, f"sleep IPC roundtrip too slow: {sleep_ms:.1f}ms")

            # Allow supervisor to finish SIGSTOP parking before wake.
            time.sleep(0.05)

            # Event-driven WAKE_REQ -> WAKE_ACK roundtrip with zero 20ms polling.
            t_wake0 = time.monotonic()
            dbus.send_power_signal("exitingScreenSaver")
            wait_for_log(log_path, "wake-ack-sent", poll_interval=0.002)
            wake_ms = (time.monotonic() - t_wake0) * 1000.0
            self.assertLess(wake_ms, 50.0, f"wake IPC roundtrip too slow: {wake_ms:.1f}ms")

            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())

            log = log_path.read_text(encoding="utf-8")
            self.assertIn("hello gen=1 epdc=1 portrait=1 rot=0 mode=0 wait=1", log)
            self.assertIn("display-ready gen=1", log)
            self.assertIn("sleep-req cycle=1 allow_cover=1", log)
            self.assertIn("wake-req cycle=1 epdc=3 portrait=2 rot=0", log)
            self.assertIn("ordinary-exit-sent", log)

            # Statusbar must have been restored via direct Upstart D-Bus on exit.
            self.assertEqual(upstart.errors, [])
            self.assertTrue(upstart.running)
            self.assertEqual(
                upstart.events,
                ["status:running", "stop:wait=True", "status:waiting", "start:wait=True"],
            )
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()
            upstart.close()

    def test_seqpacket_ipc_crash_instant_pollhup_and_upstart_restore(self) -> None:
        dbus_sock = self.tmp / "dbus.sock"
        upstart_sock = self.tmp / "upstart.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "crash.log"
        dbus = MockKindleDBus(dbus_sock)
        upstart = MockUpstartDBus(upstart_sock, initial_running=True)
        clean_env = {"PATH": ""}
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(dbus_sock),
                "--upstart-socket", str(upstart_sock),
                "--wait-display-ready",
                "--exe", sys.executable,
                "--", sys.executable, str(self.ipc_app_script), "ipc_crash", str(log_path),
            ],
            env=clean_env,
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "crashing-now", poll_interval=0.002)
            t0 = time.monotonic()
            rc = proc.wait(timeout=5)
            elapsed_ms = (time.monotonic() - t0) * 1000.0
            self.assertEqual(rc, 42)
            self.assertLess(
                elapsed_ms,
                200.0,
                f"expected instant POLLHUP crash exit, took {elapsed_ms:.1f}ms",
            )
            self.assertFalse(lock_dir.exists())
            self.assertEqual(upstart.errors, [])
            self.assertTrue(upstart.running)
            self.assertEqual(
                upstart.events,
                ["status:running", "stop:wait=True", "status:waiting", "start:wait=True"],
            )
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()
            upstart.close()

    def test_no_ipc_socket_disables_fd_env(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "no_ipc.log"
        dbus = MockKindleDBus(sock)
        try:
            res = subprocess.run(
                [
                    self.cli,
                    "--lock-dir", str(lock_dir),
                    "--dbus-socket", str(sock),
                    "--no-ipc-socket",
                    "--exe", sys.executable,
                    "--", sys.executable, str(self.ipc_app_script), "no_ipc_check", str(log_path),
                ],
                timeout=10,
                check=False,
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(lock_dir.exists())
            self.assertEqual(log_path.read_text(encoding="utf-8").strip(), "ipc_fd=None")
        finally:
            dbus.close()


if __name__ == "__main__":
    unittest.main()
