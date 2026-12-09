#!/usr/bin/env python3
"""End-to-end host tests for c/launcher/kindle_supervisor_runner over KIPC v2 + mock D-Bus."""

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


LEGACY_HANDSHAKE_FILES = frozenset(
    {
        "native-snapshot",
        "display-ready",
        "display-ready-signal",
        "lifecycle-ready",
        "sleep-request",
        "sleep-ack",
        "wake-snapshot",
        "wake-request",
        "wake-ack",
        "ordinary-exit",
    }
)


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
import array, os, signal, socket, struct, sys, time
from pathlib import Path

scenario = sys.argv[1]
log_path = Path(sys.argv[2])
lock_dir = Path(os.environ["KINDLE_SUP_DIR"])

def append(msg: str) -> None:
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(msg + "\n")
        f.flush()

def snapshot_lock_dir(tag: str) -> None:
    entries = sorted(p.name for p in lock_dir.iterdir())
    append(f"lockdir[{tag}]={','.join(entries)}")

raw_fd = os.environ.get("KINDLE_SUP_IPC_FD")
assert raw_fd is not None and raw_fd.isdigit(), f"missing KINDLE_SUP_IPC_FD: {raw_fd!r}"
sock = socket.socket(fileno=int(raw_fd))
sock.settimeout(5.0)

def encode_msg(mtype: int, flags: int, gen: int, cycle: int = 0, payload: bytes = b"") -> bytes:
    return struct.pack("<4sBBHQQHH", b"KIPC", 2, mtype, flags, gen, cycle, len(payload), 0) + payload

def _extract_fds(ancdata) -> list[int]:
    fds: list[int] = []
    for cmsg_level, cmsg_type, cmsg_data in ancdata:
        if cmsg_level == socket.SOL_SOCKET and cmsg_type == socket.SCM_RIGHTS:
            arr = array.array("i")
            usable = len(cmsg_data) - (len(cmsg_data) % arr.itemsize)
            arr.frombytes(cmsg_data[:usable])
            fds.extend(arr.tolist())
    return fds

def recv_msg():
    cmsg_len = socket.CMSG_SPACE(array.array("i").itemsize * 8)
    if sys.platform.startswith("linux"):
        data, ancdata, _flags, _addr = sock.recvmsg(284, cmsg_len)
        if not data:
            return None
        fds = _extract_fds(ancdata)
        hdr = data[:28]
        magic, ver, mtype, flags, gen, cycle, plen, res = struct.unpack("<4sBBHQQHH", hdr)
        assert magic == b"KIPC" and ver == 2 and res == 0
        payload = data[28:]
        assert len(payload) == plen
        return (mtype, flags, gen, cycle, payload, fds)

    hdr = bytearray()
    fds: list[int] = []
    while len(hdr) < 28:
        chunk, ancdata, _flags, _addr = sock.recvmsg(28 - len(hdr), cmsg_len)
        if not chunk:
            return None
        fds.extend(_extract_fds(ancdata))
        hdr.extend(chunk)
    magic, ver, mtype, flags, gen, cycle, plen, res = struct.unpack("<4sBBHQQHH", hdr)
    assert magic == b"KIPC" and ver == 2 and res == 0
    payload = bytearray()
    while len(payload) < plen:
        chunk, ancdata, _flags, _addr = sock.recvmsg(plen - len(payload), cmsg_len)
        if not chunk:
            return None
        fds.extend(_extract_fds(ancdata))
        payload.extend(chunk)
    return (mtype, flags, gen, cycle, bytes(payload), fds)

def read_and_close_fds(fds: list[int]) -> list[str]:
    vals: list[str] = []
    for fd in fds:
        try:
            os.lseek(fd, 0, os.SEEK_SET)
        except OSError:
            pass
        data = os.read(fd, 256).decode("utf-8", errors="replace").strip()
        os.close(fd)
        vals.append(data)
    return vals

# 1. HELLO_SNAPSHOT (type 1, KIPC v2)
mtype, flags, gen, cycle, payload, hello_fds = recv_msg()
assert mtype == 1, f"expected HELLO_SNAPSHOT, got {mtype}"
epdc = flags & 0x0003
portrait = (flags & 0x001C) >> 2
fb_rot = (flags & 0x0060) >> 5
lmode = (flags & 0x0180) >> 7
wait_display = (flags & 0x4000) != 0
has_fds = (flags & 0x8000) != 0
fd_mask = payload[0] if (has_fds and len(payload) >= 1) else 0
fd_texts = read_and_close_fds(hello_fds)
append(
    f"hello gen={gen} epdc={epdc} portrait={portrait} rot={fb_rot} "
    f"mode={lmode} wait={int(wait_display)} fd_mask={fd_mask} fds={'|'.join(fd_texts)}"
)
snapshot_lock_dir("after_hello")

# 2. DISPLAY_READY (type 2) if wait_display was requested
if wait_display:
    mtype, flags, dgen, _, _, dfds = recv_msg()
    assert mtype == 2 and dgen == gen and not dfds, f"expected DISPLAY_READY, got {mtype} gen={dgen}"
    append(f"display-ready gen={dgen}")

# 3. LIFECYCLE_READY (type 3, FRAMEBUFFER8_CAP = 0x2000 unless disabled for reprobe scenario)
fb8_cap = 0x0000 if scenario == "ipc_reprobe_wake_fds" else 0x2000
sock.sendall(encode_msg(3, fb8_cap, gen))
append("lifecycle-ready-sent")

if scenario == "ordinary":
    sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
    append("ordinary-exit-sent")
    sock.close()
    sys.exit(0)

if scenario == "ipc_crash":
    append("crashing-now")
    os._exit(42)

if scenario == "timeout_then_resume":
    if lmode == 1:
        append(f"resumed-cold-ok gen={gen} env_gen={os.environ.get('KINDLE_SUP_GEN', '')}")
        sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
        sock.close()
        sys.exit(0)
    # Receive SLEEP_REQ and intentionally ignore it to trigger suspend timeout + cold resume.
    mtype, flags, sgen, scycle, _, _ = recv_msg()
    assert mtype == 4 and sgen == gen
    append(f"ignored-sleep-req cycle={scycle}")
    while True:
        time.sleep(0.05)

if scenario == "resume_timeout_cold_restart":
    if lmode == 1:
        append(f"restarted-after-resume-timeout gen={gen} env_gen={os.environ.get('KINDLE_SUP_GEN', '')}")
        sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
        sock.close()
        sys.exit(0)
    mtype, flags, sgen, scycle, _, _ = recv_msg()
    assert mtype == 4 and sgen == gen
    append("sleep-ack-sent")
    sock.sendall(encode_msg(5, 0x0400, gen, scycle))
    mtype, flags, wgen, wcycle, _, _ = recv_msg()
    assert mtype == 6 and wgen == gen and wcycle == scycle
    append(f"ignored-wake-req cycle={wcycle}")
    while True:
        time.sleep(0.05)

if scenario == "usb_during_sleep_handshake":
    def on_term(*_):
        append("got-sigterm-mid-sleep")
        sys.exit(0)
    signal.signal(signal.SIGTERM, on_term)
    mtype, flags, sgen, scycle, _, _ = recv_msg()
    assert mtype == 4 and sgen == gen
    append(f"stalling-sleep-req cycle={scycle}")
    while True:
        time.sleep(0.05)

if scenario == "fifo_logger":
    fifo_path = Path(sys.argv[3])
    with open(fifo_path, "wb", buffering=0) as fifo:
        for i in range(12):
            fifo.write(f"LINE-{i:02d}-0123456789ABCDEF\n".encode("utf-8"))
            time.sleep(0.01)
    append("fifo-writes-done")
    sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
    sock.close()
    sys.exit(0)

if scenario == "usb_exit":
    def on_term(*_):
        append("got-sigterm")
        sys.exit(0)
    signal.signal(signal.SIGTERM, on_term)
    while True:
        time.sleep(0.05)

# scenario in ("ipc_sleep_wake", "ipc_reprobe_wake_fds"): pure KIPC v2, zero SIGUSR1/SIGUSR2!
mtype, flags, sgen, scycle, _, sfds = recv_msg()
assert mtype == 4 and sgen == gen and not sfds, f"expected SLEEP_REQ, got {mtype}"
allow_cover = 1 if (flags & 0x1000) else 0
append(f"sleep-req cycle={scycle} allow_cover={allow_cover}")
snapshot_lock_dir("during_sleep_req")
# Log before sending SLEEP_ACK since the supervisor may immediately SIGSTOP us on receipt.
append("sleep-ack-sent")
sock.sendall(encode_msg(5, 0x0C00 if allow_cover else 0x0400, gen, scycle))

mtype, flags, wgen, wcycle, wpayload, wfds = recv_msg()
assert mtype == 6 and wgen == gen and wcycle == scycle, f"expected WAKE_REQ, got {mtype}"
w_epdc = flags & 0x0003
w_portrait = (flags & 0x001C) >> 2
w_rot = (flags & 0x0060) >> 5
w_has_fds = (flags & 0x8000) != 0
w_fd_mask = wpayload[0] if (w_has_fds and len(wpayload) >= 1) else 0
w_fd_texts = read_and_close_fds(wfds)
append(
    f"wake-req cycle={wcycle} epdc={w_epdc} portrait={w_portrait} rot={w_rot} "
    f"fd_mask={w_fd_mask} fds={'|'.join(w_fd_texts)}"
)
snapshot_lock_dir("after_wake_req")
sock.sendall(encode_msg(7, 0x0400, gen, wcycle))
append("wake-ack-sent")

sock.sendall(encode_msg(8, 0, gen, 0, struct.pack("<I", os.getpid())))
append("ordinary-exit-sent")
sock.close()
sys.exit(0)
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

    def _assert_zero_legacy_files_in_log(self, log: str) -> None:
        checked = False
        for line in log.splitlines():
            if line.startswith("lockdir["):
                checked = True
                entries = set(line.split("=", 1)[1].split(",")) - {""}
                overlap = entries & LEGACY_HANDSHAKE_FILES
                self.assertEqual(
                    overlap,
                    set(),
                    f"legacy handshake files found in lockdir: {sorted(overlap)} (all={sorted(entries)})",
                )
        self.assertTrue(checked, f"no lockdir snapshot found in log:\n{log}")

    def test_ordinary_startup_snapshot_scm_rights_and_zero_legacy_files(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "app.log"
        fb_file = self.tmp / "mock_fb0"
        touch_file = self.tmp / "mock_touch"
        stylus_file = self.tmp / "mock_stylus"
        fb_file.write_text("FB0-SECRET-DATA\n", encoding="utf-8")
        touch_file.write_text("TOUCH-SECRET-DATA\n", encoding="utf-8")
        stylus_file.write_text("STYLUS-SECRET-DATA\n", encoding="utf-8")

        dbus = MockKindleDBus(sock)
        try:
            res = subprocess.run(
                [
                    self.cli,
                    "--lock-dir", str(lock_dir),
                    "--dbus-socket", str(sock),
                    "--pass-fb-file", str(fb_file),
                    "--pass-touch-file", str(touch_file),
                    "--pass-stylus-file", str(stylus_file),
                    "--exe", sys.executable,
                    "--", sys.executable, str(self.ipc_app_script), "ordinary", str(log_path),
                ],
                timeout=10,
                check=False,
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(lock_dir.exists())
            log = log_path.read_text(encoding="utf-8")
            self.assertIn(
                "hello gen=1 epdc=1 portrait=1 rot=0 mode=0 wait=0 fd_mask=7 "
                "fds=FB0-SECRET-DATA|TOUCH-SECRET-DATA|STYLUS-SECRET-DATA",
                log,
            )
            self.assertIn("ordinary-exit-sent", log)
            self._assert_zero_legacy_files_in_log(log)
        finally:
            dbus.close()

    def test_reprobed_wake_passes_scm_rights_device_fds(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "reprobe.log"
        fb_file = self.tmp / "mock_fb0"
        touch_file = self.tmp / "mock_touch"
        fb_file.write_text("FB0-REPROBED\n", encoding="utf-8")
        touch_file.write_text("TOUCH-REPROBED\n", encoding="utf-8")

        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--no-cover-sleep",
                "--pass-device-paths",
                "--fb-path", str(fb_file),
                "--touch-path", str(touch_file),
                "--exe", sys.executable,
                "--", sys.executable, str(self.ipc_app_script), "ipc_reprobe_wake_fds", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent", poll_interval=0.005)
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "sleep-ack-sent", poll_interval=0.005)
            time.sleep(0.05)
            dbus.send_power_signal("outOfScreenSaver")
            log = wait_for_log(log_path, "wake-ack-sent", poll_interval=0.005)
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
            log = log_path.read_text(encoding="utf-8")
            self.assertIn(
                "hello gen=1 epdc=1 portrait=1 rot=0 mode=0 wait=0 fd_mask=3 "
                "fds=FB0-REPROBED|TOUCH-REPROBED",
                log,
            )
            self.assertIn("sleep-req cycle=1 allow_cover=0", log)
            self.assertIn(
                "wake-req cycle=1 epdc=1 portrait=1 rot=0 fd_mask=3 "
                "fds=FB0-REPROBED|TOUCH-REPROBED",
                log,
            )
            self._assert_zero_legacy_files_in_log(log)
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
                "--", sys.executable, str(self.ipc_app_script), "timeout_then_resume", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent")
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "ignored-sleep-req cycle=1")
            time.sleep(0.4)
            dbus.send_power_signal("exitingScreenSaver")
            log = wait_for_log(log_path, "resumed-cold-ok")
            self.assertIn("mode=1", log)
            self.assertIn("resumed-cold-ok gen=2 env_gen=2", log)
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
            self._assert_zero_legacy_files_in_log(log)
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
                "--", sys.executable, str(self.ipc_app_script), "usb_exit", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent")
            dbus.send_power_signal("usbConfigured")
            wait_for_log(log_path, "got-sigterm")
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
            self._assert_zero_legacy_files_in_log(log_path.read_text(encoding="utf-8"))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()

    def test_upstart_dbus_and_kipc_v2_full_lifecycle(self) -> None:
        dbus_sock = self.tmp / "dbus.sock"
        upstart_sock = self.tmp / "upstart.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "ipc.log"
        fb_file = self.tmp / "mock_fb0"
        fb_file.write_text("FB0-FULL-CYCLE\n", encoding="utf-8")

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
                "--pass-fb-file", str(fb_file),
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

            # Event-driven SLEEP_REQ -> SLEEP_ACK roundtrip with zero polling.
            t_sleep0 = time.monotonic()
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "sleep-ack-sent", poll_interval=0.002)
            sleep_ms = (time.monotonic() - t_sleep0) * 1000.0
            self.assertLess(sleep_ms, 50.0, f"sleep IPC roundtrip too slow: {sleep_ms:.1f}ms")

            # Allow supervisor to finish SIGSTOP parking before wake.
            time.sleep(0.05)

            # Event-driven WAKE_REQ -> WAKE_ACK roundtrip with zero polling.
            t_wake0 = time.monotonic()
            dbus.send_power_signal("exitingScreenSaver")
            wait_for_log(log_path, "wake-ack-sent", poll_interval=0.002)
            wake_ms = (time.monotonic() - t_wake0) * 1000.0
            self.assertLess(wake_ms, 50.0, f"wake IPC roundtrip too slow: {wake_ms:.1f}ms")

            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())

            log = log_path.read_text(encoding="utf-8")
            self.assertIn(
                "hello gen=1 epdc=1 portrait=1 rot=0 mode=0 wait=1 fd_mask=1 fds=FB0-FULL-CYCLE",
                log,
            )
            self.assertIn("display-ready gen=1", log)
            self.assertIn("sleep-req cycle=1 allow_cover=1", log)
            self.assertIn("wake-req cycle=1 epdc=3 portrait=2 rot=0 fd_mask=0 fds=", log)
            self.assertIn("ordinary-exit-sent", log)
            self._assert_zero_legacy_files_in_log(log)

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

    def test_kipc_v2_crash_instant_pollhup_and_upstart_restore(self) -> None:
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
            self._assert_zero_legacy_files_in_log(log_path.read_text(encoding="utf-8"))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()
            upstart.close()

    def test_resume_timeout_cold_restart_increments_generation(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "resume_timeout.log"
        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--no-cover-sleep",
                "--no-sigstop",
                "--resume-timeout-ms", "200",
                "--exe", sys.executable,
                "--", sys.executable, str(self.ipc_app_script), "resume_timeout_cold_restart", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent")
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "sleep-ack-sent")
            time.sleep(0.05)
            dbus.send_power_signal("exitingScreenSaver")
            wait_for_log(log_path, "ignored-wake-req cycle=1")
            log = wait_for_log(log_path, "restarted-after-resume-timeout")
            self.assertIn("restarted-after-resume-timeout gen=2 env_gen=2", log)
            self.assertEqual(proc.wait(timeout=5), 0)
            self.assertFalse(lock_dir.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()

    def test_usb_configured_aborts_long_sleep_handshake_immediately(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "usb_mid_sleep.log"
        dbus = MockKindleDBus(sock)
        proc = subprocess.Popen(
            [
                self.cli,
                "--lock-dir", str(lock_dir),
                "--dbus-socket", str(sock),
                "--suspend-timeout-ms", "5000",
                "--exe", sys.executable,
                "--", sys.executable, str(self.ipc_app_script), "usb_during_sleep_handshake", str(log_path),
            ]
        )
        try:
            self.assertTrue(dbus.wait_connected())
            wait_for_log(log_path, "lifecycle-ready-sent")
            dbus.send_power_signal("goingToScreenSaver")
            wait_for_log(log_path, "stalling-sleep-req cycle=1", poll_interval=0.005)
            t0 = time.monotonic()
            dbus.send_power_signal("usbConfigured")
            wait_for_log(log_path, "got-sigterm-mid-sleep", poll_interval=0.005)
            self.assertEqual(proc.wait(timeout=5), 0)
            elapsed_ms = (time.monotonic() - t0) * 1000.0
            self.assertLess(
                elapsed_ms,
                1000.0,
                f"usbConfigured was starved during 5s sleep handshake ({elapsed_ms:.1f}ms)",
            )
            self.assertFalse(lock_dir.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            dbus.close()

    def test_auto_probe_touch_and_stylus_paths_for_scm_rights(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "autoprobe.log"
        fb_file = self.tmp / "mock_fb0"
        fb_file.write_text("FB0-AUTOPROBE\n", encoding="utf-8")

        dev_input = self.tmp / "dev_input"
        sysfs_input = self.tmp / "sysfs_input"
        dev_input.mkdir()
        sysfs_input.mkdir()

        bits_per_long = struct.calcsize("L") * 8

        def fmt_bitmap(*bits: int) -> str:
            if not bits:
                return "0"
            max_word = max(b // bits_per_long for b in bits)
            words = [0] * (max_word + 1)
            for b in bits:
                words[b // bits_per_long] |= 1 << (b % bits_per_long)
            return " ".join(f"{w:x}" for w in reversed(words))

        # event0: non-touch button device (no ABS_MT, no BTN_TOOL_PEN)
        (dev_input / "event0").write_text("KEYS-ONLY\n", encoding="utf-8")
        cap0 = sysfs_input / "event0" / "device" / "capabilities"
        cap0.mkdir(parents=True)
        (cap0 / "abs").write_text("0\n", encoding="utf-8")
        (cap0 / "key").write_text("100000\n", encoding="utf-8")
        (sysfs_input / "event0" / "device" / "name").write_text("gpio-keys\n", encoding="utf-8")

        # event1: non-Wacom stylus node (`stylus-custom`) with BTN_TOOL_PEN + ABS_X/Y;
        # must be skipped as touchscreen and overridden by WacomDigitizer on event3.
        (dev_input / "event1").write_text("STYLUS-CUSTOM-EVENT1\n", encoding="utf-8")
        cap1 = sysfs_input / "event1" / "device" / "capabilities"
        cap1.mkdir(parents=True)
        (cap1 / "abs").write_text(fmt_bitmap(0x00, 0x01) + "\n", encoding="utf-8")
        (cap1 / "key").write_text(fmt_bitmap(0x140, 0x14a) + "\n", encoding="utf-8")
        (sysfs_input / "event1" / "device" / "name").write_text("stylus-custom\n", encoding="utf-8")

        # event2: accelerometer with ABS_X/ABS_Y but no BTN_TOUCH; must never match touch.
        (dev_input / "event2").write_text("ACCEL-EVENT2\n", encoding="utf-8")
        cap2 = sysfs_input / "event2" / "device" / "capabilities"
        cap2.mkdir(parents=True)
        (cap2 / "abs").write_text(fmt_bitmap(0x00, 0x01) + "\n", encoding="utf-8")
        (cap2 / "key").write_text("0\n", encoding="utf-8")
        (sysfs_input / "event2" / "device" / "name").write_text("bma4xy_feature\n", encoding="utf-8")

        # event3: Wacom EMR stylus (BTN_TOOL_PEN=0x140 -> bit 320; also has ABS_X/ABS_Y)
        (dev_input / "event3").write_text("STYLUS-AUTO-EVENT3\n", encoding="utf-8")
        cap3 = sysfs_input / "event3" / "device" / "capabilities"
        cap3.mkdir(parents=True)
        (cap3 / "abs").write_text(fmt_bitmap(0x00, 0x01) + "\n", encoding="utf-8")
        (cap3 / "key").write_text(fmt_bitmap(0x140, 0x14a) + "\n", encoding="utf-8")
        (sysfs_input / "event3" / "device" / "name").write_text("WacomDigitizer\n", encoding="utf-8")

        # event4: capacitive MT touch (ABS_MT_POSITION_X=0x35, ABS_MT_POSITION_Y=0x36)
        (dev_input / "event4").write_text("TOUCH-AUTO-EVENT4\n", encoding="utf-8")
        cap4 = sysfs_input / "event4" / "device" / "capabilities"
        cap4.mkdir(parents=True)
        (cap4 / "abs").write_text(fmt_bitmap(0x35, 0x36) + "\n", encoding="utf-8")
        (cap4 / "key").write_text("0\n", encoding="utf-8")
        (sysfs_input / "event4" / "device" / "name").write_text("pt_mt\n", encoding="utf-8")

        dbus = MockKindleDBus(sock)
        try:
            res = subprocess.run(
                [
                    self.cli,
                    "--lock-dir", str(lock_dir),
                    "--dbus-socket", str(sock),
                    "--pass-device-paths",
                    "--fb-path", str(fb_file),
                    "--dev-input-root", str(dev_input),
                    "--sysfs-input-root", str(sysfs_input),
                    "--exe", sys.executable,
                    "--", sys.executable, str(self.ipc_app_script), "ordinary", str(log_path),
                ],
                timeout=10,
                check=False,
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(lock_dir.exists())
            log = log_path.read_text(encoding="utf-8")
            self.assertIn(
                "hello gen=1 epdc=1 portrait=1 rot=0 mode=0 wait=0 fd_mask=7 "
                "fds=FB0-AUTOPROBE|TOUCH-AUTO-EVENT4|STYLUS-AUTO-EVENT3",
                log,
            )
        finally:
            dbus.close()

    def test_builtin_fifo_log_sink_bounded_rotation(self) -> None:
        sock = self.tmp / "dbus.sock"
        lock_dir = self.tmp / "app.lock"
        log_path = self.tmp / "fifo_app.log"
        fifo_path = self.tmp / "app.fifo"
        sink_file = self.tmp / "sink.log"
        rotated_file = self.tmp / "sink.log.1"

        dbus = MockKindleDBus(sock)
        try:
            res = subprocess.run(
                [
                    self.cli,
                    "--lock-dir", str(lock_dir),
                    "--dbus-socket", str(sock),
                    "--log-fifo", str(fifo_path),
                    "--log-file", str(sink_file),
                    "--log-max-bytes", "100",
                    "--exe", sys.executable,
                    "--", sys.executable, str(self.ipc_app_script), "fifo_logger", str(log_path), str(fifo_path),
                ],
                timeout=10,
                check=False,
            )
            self.assertEqual(res.returncode, 0)
            self.assertFalse(lock_dir.exists())
            self.assertFalse(fifo_path.exists())
            self.assertTrue(sink_file.exists())
            self.assertTrue(rotated_file.exists())
            cur_bytes = sink_file.read_bytes()
            rot_bytes = rotated_file.read_bytes()
            self.assertLessEqual(len(cur_bytes), 100)
            self.assertLessEqual(len(rot_bytes), 100)
            self.assertGreater(len(cur_bytes), 0)
            self.assertGreater(len(rot_bytes), 0)
            combined = rot_bytes.decode("utf-8") + cur_bytes.decode("utf-8")
            self.assertIn("LINE-11-0123456789ABCDEF", combined)
        finally:
            dbus.close()


if __name__ == "__main__":
    unittest.main()
