"""Host + mock Unix-socket D-Bus tests for c/native_query."""

from __future__ import annotations

import os
import socket
import struct
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path


def _align(buf: bytearray, n: int) -> None:
    rem = len(buf) % n
    if rem:
        buf.extend(b"\x00" * (n - rem))


def _dbus_str(buf: bytearray, s: str) -> None:
    _align(buf, 4)
    raw = s.encode("utf-8")
    buf.extend(struct.pack("<I", len(raw)))
    buf.extend(raw)
    buf.append(0)


def _dbus_msg(
    msg_type: int,
    serial: int,
    fields: list[tuple[int, str, object]],
    body: bytes = b"",
) -> bytes:
    hdr_fields = bytearray()
    for code, sig, val in fields:
        _align(hdr_fields, 8)
        hdr_fields.append(code)
        hdr_fields.append(len(sig))
        hdr_fields.extend(sig.encode("ascii"))
        hdr_fields.append(0)
        if sig in ("s", "o"):
            _dbus_str(hdr_fields, str(val))
        elif sig == "g":
            raw = str(val).encode("ascii")
            hdr_fields.append(len(raw))
            hdr_fields.extend(raw)
            hdr_fields.append(0)
        elif sig == "u":
            _align(hdr_fields, 4)
            hdr_fields.extend(struct.pack("<I", int(val)))
    hdr = bytearray(struct.pack("<BBBBIII", ord("l"), msg_type, 0, 1, len(body), serial, len(hdr_fields)))
    hdr.extend(hdr_fields)
    _align(hdr, 8)
    hdr.extend(body)
    return bytes(hdr)


def _read_exact(conn: socket.socket, n: int) -> bytes:
    out = bytearray()
    while len(out) < n:
        chunk = conn.recv(n - len(out))
        if not chunk:
            raise EOFError("short read")
        out.extend(chunk)
    return bytes(out)


def _read_dbus_frame(conn: socket.socket) -> tuple[int, int, str]:
    fixed = _read_exact(conn, 16)
    _, msg_type, _, _, body_len, serial, flen = struct.unpack("<BBBBIII", fixed)
    pad = (8 - (flen % 8)) % 8
    fbytes = _read_exact(conn, flen + pad)
    if body_len:
        _read_exact(conn, body_len)
    # Extract member name from header fields (code 3)
    member = ""
    pos = 0
    while pos < flen:
        pos = (pos + 7) & ~7
        if pos >= flen:
            break
        code = fbytes[pos]
        pos += 1
        sig_len = fbytes[pos]
        pos += 1
        sig = fbytes[pos : pos + sig_len].decode("ascii")
        pos += sig_len + 1
        if sig in ("s", "o"):
            pos = (pos + 3) & ~3
            slen = struct.unpack_from("<I", fbytes, pos)[0]
            pos += 4
            sval = fbytes[pos : pos + slen].decode("utf-8", "replace")
            pos += slen + 1
            if code == 3:
                member = sval
        elif sig == "g":
            slen = fbytes[pos]
            pos += 1 + slen + 1
        elif sig == "u":
            pos = (pos + 3) & ~3
            pos += 4
    return msg_type, serial, member


def _lipc_str_body(value: str) -> bytes:
    b = bytearray(struct.pack("<I", 0))
    _dbus_str(b, value)
    return bytes(b)


class NativeQueryTests(unittest.TestCase):
    def setUp(self) -> None:
        self.cli = os.environ["KINDLE_NQ_TEST_CLI"]
        self.tmp = tempfile.TemporaryDirectory()
        self.sock_path = str(Path(self.tmp.name) / "bus.sock")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def _handshake(self, conn: socket.socket) -> None:
        assert _read_exact(conn, 1) == b"\x00"
        line = bytearray()
        while not line.endswith(b"\r\n"):
            line.extend(_read_exact(conn, 1))
        assert line.startswith(b"AUTH EXTERNAL")
        conn.sendall(b"OK 0123456789abcdef\r\n")
        line = bytearray()
        while not line.endswith(b"\r\n"):
            line.extend(_read_exact(conn, 1))
        assert line == b"BEGIN\r\n"
        _, serial, member = _read_dbus_frame(conn)
        assert member == "Hello"
        b = bytearray()
        _dbus_str(b, ":1.1")
        conn.sendall(_dbus_msg(2, 100, [(5, "u", serial), (8, "g", "s")], bytes(b)))

    def test_status_batch_and_optional_warmth_missing(self) -> None:
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(self.sock_path)
        srv.listen(1)

        def serve() -> None:
            conn, _ = srv.accept()
            with conn:
                self._handshake(conn)
                replies = {
                    "getstateStr": (2, "Active"),
                    "getcmStateStr": (2, "Connected"),
                    "getbattLevelStr": (2, "88"),
                    "getisChargingStr": (2, "1"),
                    "getflIntensityStr": (2, "12"),
                    "getcurrentAmberLevelStr": (3, "unsupported"),
                    "getepdcModeStr": (2, "normal"),
                }
                reqs = [_read_dbus_frame(conn) for _ in range(7)]
                # Reply out of order to verify serial matching
                for idx, (_, serial, member) in enumerate(reversed(reqs)):
                    mtype, val = replies[member]
                    if mtype == 2:
                        conn.sendall(
                            _dbus_msg(2, 200 + idx, [(5, "u", serial), (8, "g", "us")], _lipc_str_body(val))
                        )
                    else:
                        conn.sendall(
                            _dbus_msg(
                                3,
                                200 + idx,
                                [(5, "u", serial), (4, "s", "org.freedesktop.DBus.Error.Failed")],
                            )
                        )

        t = threading.Thread(target=serve, daemon=True)
        t.start()
        try:
            res = subprocess.run(
                [self.cli, self.sock_path, "status"],
                check=True,
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(
                res.stdout.strip(),
                "state=Active wifi=1 batt=88 charging=1 fl=12 warmth=0:0 epdc=normal",
            )
        finally:
            srv.close()
            t.join(timeout=2)

    def test_powerd_signal_subscription_and_classification(self) -> None:
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(self.sock_path)
        srv.listen(1)

        def serve() -> None:
            conn, _ = srv.accept()
            with conn:
                self._handshake(conn)
                _, serial, member = _read_dbus_frame(conn)
                assert member == "AddMatch"
                conn.sendall(_dbus_msg(2, 300, [(5, "u", serial)]))
                conn.sendall(
                    _dbus_msg(
                        4,
                        301,
                        [(2, "s", "com.lab126.powerd"), (3, "s", "goingToScreenSaver")],
                    )
                )
                conn.sendall(
                    _dbus_msg(
                        4,
                        302,
                        [(2, "s", "com.lab126.powerd"), (3, "s", "resumed")],
                    )
                )

        t = threading.Thread(target=serve, daemon=True)
        t.start()
        try:
            res = subprocess.run(
                [self.cli, self.sock_path, "powerd"],
                check=True,
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(
                res.stdout.strip().splitlines(),
                ["event=1 member=goingToScreenSaver", "event=6 member=resumed"],
            )
        finally:
            srv.close()
            t.join(timeout=2)

    def test_parsers_and_strided_framebuffer_pread(self) -> None:
        fb_file = Path(self.tmp.name) / "mock_fb0"
        # 2 rows of stride 6 (visible xres=4): [1,2,3,4, pad,pad, 7,8,9,10, pad,pad]
        fb_file.write_bytes(bytes([1, 2, 3, 4, 99, 99, 7, 8, 9, 10, 99, 99]))
        res = subprocess.run(
            [self.cli, str(fb_file), "self-test"],
            check=True,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(res.stdout.strip(), "self-test=OK")


if __name__ == "__main__":
    unittest.main()
