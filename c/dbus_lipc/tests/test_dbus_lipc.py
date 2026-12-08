#!/usr/bin/env python3
"""Integration tests for c/dbus_lipc using a local mock D-Bus 1.0 Unix socket."""

from __future__ import annotations

import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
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


def _hdr_field(buf: bytearray, code: int, sig: str, value) -> None:
    _align(buf, 8)
    buf.append(code)
    buf.append(len(sig))
    buf.extend(sig.encode("ascii"))
    buf.append(0)
    if sig == "u":
        _align(buf, 4)
        buf.extend(struct.pack("<I", value))
    elif sig in ("s", "o"):
        _dbus_str(buf, value)
    elif sig == "g":
        raw = value.encode("ascii")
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
    elif meta.get("sig") == "i" and len(body) >= 4:
        meta["arg_i"] = struct.unpack_from("<i", body, 0)[0]
    return meta


def read_sasl_line(conn: socket.socket) -> bytes:
    buf = bytearray()
    while not buf.endswith(b"\r\n"):
        buf.extend(read_exact(conn, 1))
    return bytes(buf)


class DbusLipcTests(unittest.TestCase):
    CLI_BIN = Path(os.environ["KINDLE_DBUS_TEST_CLI"])

    def test_pipelined_out_of_order_batch_with_interleaved_signal(self) -> None:
        def handler(conn: socket.socket) -> None:
            # All 3 calls arrive pipelined before any reply is sent.
            calls = [read_dbus_call(conn) for _ in range(3)]
            assert [c["member"] for c in calls] == [
                "getorientationStr",
                "getstateStr",
                "getmissingOptStr",
            ]
            # Interleave a power signal mid-batch!
            sig_body = bytearray()
            _dbus_str(sig_body, "sleep-now")
            conn.sendall(
                encode_frame(
                    4,
                    200,
                    [
                        (1, "o", "/default"),
                        (2, "s", "com.lab126.powerd"),
                        (3, "s", "goingToScreenSaver"),
                        (8, "g", "s"),
                    ],
                    bytes(sig_body),
                )
            )
            # Reply in REVERSE order, with an ERROR for the optional query.
            conn.sendall(
                encode_frame(
                    3,
                    201,
                    [(4, "s", "com.lab126.NoSuchProperty"), (5, "u", calls[2]["serial"])],
                )
            )
            b1 = bytearray(struct.pack("<I", 0))
            _dbus_str(b1, "  Active \n")
            conn.sendall(
                encode_frame(2, 202, [(5, "u", calls[1]["serial"]), (8, "g", "us")], bytes(b1))
            )
            b0 = bytearray(struct.pack("<I", 0))
            _dbus_str(b0, " U ")
            conn.sendall(
                encode_frame(2, 203, [(5, "u", calls[0]["serial"]), (8, "g", "us")], bytes(b0))
            )

        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "dbus.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)
            errors: list[BaseException] = []

            def worker():
                try:
                    conn, _ = srv.accept()
                    with conn:
                        assert read_exact(conn, 1) == b"\x00"
                        assert read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
                        conn.sendall(b"OK deadbeef\r\n")
                        assert read_sasl_line(conn) == b"BEGIN\r\n"
                        hello = read_dbus_call(conn)
                        body = bytearray()
                        _dbus_str(body, ":1.7")
                        conn.sendall(
                            encode_frame(2, 100, [(5, "u", hello["serial"]), (8, "g", "s")], bytes(body))
                        )
                        handler(conn)
                except BaseException as exc:  # noqa: BLE001
                    errors.append(exc)
                finally:
                    srv.close()

            t = threading.Thread(target=worker, daemon=True)
            t.start()
            proc = subprocess.run(
                [str(self.CLI_BIN), str(sock_path), "batch"],
                capture_output=True,
                text=True,
                timeout=5,
            )
            t.join(timeout=5)
            self.assertEqual(errors, [])
            self.assertEqual(proc.returncode, 0, proc.stderr)
            lines = proc.stdout.strip().splitlines()
            self.assertEqual(
                lines,
                [
                    "q0=U",
                    "q1=Active",
                    "q2_ok=0",
                    "sig=com.lab126.powerd.goingToScreenSaver:sleep-now",
                ],
            )

    def test_pipelined_add_match_and_signal_polling(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "dbus.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)
            errors: list[BaseException] = []

            def worker():
                try:
                    conn, _ = srv.accept()
                    with conn:
                        assert read_exact(conn, 1) == b"\x00"
                        assert read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
                        conn.sendall(b"OK cafebabe\r\n")
                        assert read_sasl_line(conn) == b"BEGIN\r\n"
                        hello = read_dbus_call(conn)
                        body = bytearray()
                        _dbus_str(body, ":1.9")
                        conn.sendall(
                            encode_frame(2, 100, [(5, "u", hello["serial"]), (8, "g", "s")], bytes(body))
                        )
                        m0 = read_dbus_call(conn)
                        m1 = read_dbus_call(conn)
                        assert m0["member"] == "AddMatch" and "goingToScreenSaver" in str(m0.get("arg_s"))
                        assert m1["member"] == "AddMatch" and "outOfScreenSaver" in str(m1.get("arg_s"))
                        conn.sendall(encode_frame(2, 101, [(5, "u", m1["serial"])]))
                        conn.sendall(encode_frame(2, 102, [(5, "u", m0["serial"])]))

                        for seq, (member, payload) in enumerate(
                            [("goingToScreenSaver", "cover"), ("outOfScreenSaver", "wake")],
                            start=200,
                        ):
                            sb = bytearray()
                            _dbus_str(sb, payload)
                            conn.sendall(
                                encode_frame(
                                    4,
                                    seq,
                                    [
                                        (1, "o", "/default"),
                                        (2, "s", "com.lab126.powerd"),
                                        (3, "s", member),
                                        (8, "g", "s"),
                                    ],
                                    bytes(sb),
                                )
                            )
                except BaseException as exc:  # noqa: BLE001
                    errors.append(exc)
                finally:
                    srv.close()

            t = threading.Thread(target=worker, daemon=True)
            t.start()
            proc = subprocess.run(
                [str(self.CLI_BIN), str(sock_path), "signals"],
                capture_output=True,
                text=True,
                timeout=5,
            )
            t.join(timeout=5)
            self.assertEqual(errors, [])
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(
                proc.stdout.strip().splitlines(),
                [
                    "sig0=com.lab126.powerd.goingToScreenSaver:cover",
                    "sig1=com.lab126.powerd.outOfScreenSaver:wake",
                ],
            )

    def test_lipc_get_int_and_set_int(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "dbus.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)
            errors: list[BaseException] = []

            def worker():
                try:
                    conn, _ = srv.accept()
                    with conn:
                        assert read_exact(conn, 1) == b"\x00"
                        assert read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
                        conn.sendall(b"OK facefeed\r\n")
                        assert read_sasl_line(conn) == b"BEGIN\r\n"
                        hello = read_dbus_call(conn)
                        body = bytearray()
                        _dbus_str(body, ":1.11")
                        conn.sendall(
                            encode_frame(2, 100, [(5, "u", hello["serial"]), (8, "g", "s")], bytes(body))
                        )
                        c0 = read_dbus_call(conn)
                        assert c0["member"] == "getbattLevelInt"
                        conn.sendall(
                            encode_frame(2, 101, [(5, "u", c0["serial"]), (8, "g", "ui")], struct.pack("<Ii", 0, 96))
                        )
                        c1 = read_dbus_call(conn)
                        assert c1["member"] == "getbadIntInt"
                        conn.sendall(
                            encode_frame(2, 102, [(5, "u", c1["serial"]), (8, "g", "ui")], struct.pack("<Ii", 7, 0))
                        )
                        c2 = read_dbus_call(conn)
                        assert c2["member"] == "setflIntensityInt" and c2.get("arg_i") == 14
                        conn.sendall(
                            encode_frame(2, 103, [(5, "u", c2["serial"]), (8, "g", "u")], struct.pack("<I", 0))
                        )
                        c3 = read_dbus_call(conn)
                        assert c3["member"] == "setcurrentAmberLevelInt" and c3.get("arg_i") == 9
                        conn.sendall(
                            encode_frame(2, 104, [(5, "u", c3["serial"]), (8, "g", "u")], struct.pack("<I", 5))
                        )
                except BaseException as exc:  # noqa: BLE001
                    errors.append(exc)
                finally:
                    srv.close()

            t = threading.Thread(target=worker, daemon=True)
            t.start()
            proc = subprocess.run(
                [str(self.CLI_BIN), str(sock_path), "int_rw"],
                capture_output=True,
                text=True,
                timeout=5,
            )
            t.join(timeout=5)
            self.assertEqual(errors, [])
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(
                proc.stdout.strip().splitlines(),
                ["get_ok=1 batt=96", "get_fail=0", "set_ok=1", "set_fail=0"],
            )

    def test_unix_bus_address_parsing_parity(self) -> None:
        valid_cases = [
            (
                "unix:path=/tmp/test%20bus.sock,guid=1234",
                "/tmp/test bus.sock",
            ),
            (
                "unix:guid=abc,path=/var/run/dbus/system%2Dbus;tcp:host=127.0.0.1",
                "/var/run/dbus/system-bus",
            ),
            (
                "unix:tmpdir=/tmp,path=/var/run/dbus/system_bus_socket",
                "/var/run/dbus/system_bus_socket",
            ),
            (
                "unix:path=/tmp/a%2Fb%20c;unix:path=/tmp/ignored",
                "/tmp/a/b c",
            ),
        ]
        for addr, expected in valid_cases:
            proc = subprocess.run(
                [str(self.CLI_BIN), "-", "addr_parse", addr],
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(proc.stdout.strip(), f"OK:{expected}", addr)

        invalid_cases = [
            "tcp:host=127.0.0.1,port=1234",
            "unix:abstract=/tmp/foo",
            "unix:path=/tmp/bad%2",
            "unix:path=/tmp/bad%ZZ",
            "unix:path=relative/socket",
            "unix:path=/tmp/nul%00sock",
            "unix:path=",
            "unix:guid=1234",
            "unix:path=/tmp/%ffbadutf8",
        ]
        for addr in invalid_cases:
            proc = subprocess.run(
                [str(self.CLI_BIN), "-", "addr_parse", addr],
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(proc.stdout.strip(), "ERR", addr)

        # Verify DBUS_SYSTEM_BUS_ADDRESS env resolution matches direct parsing and default fallback.
        env_valid = dict(os.environ)
        env_valid["DBUS_SYSTEM_BUS_ADDRESS"] = (
            "unix:guid=1,path=/tmp/env%20bus.sock;unix:path=/tmp/second.sock"
        )
        proc = subprocess.run(
            [str(self.CLI_BIN), "-", "addr_parse"],
            env=env_valid,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), "OK:/tmp/env bus.sock")

        env_default = dict(os.environ)
        env_default.pop("DBUS_SYSTEM_BUS_ADDRESS", None)
        proc = subprocess.run(
            [str(self.CLI_BIN), "-", "addr_parse"],
            env=env_default,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), "OK:/var/run/dbus/system_bus_socket")


if __name__ == "__main__":
    unittest.main()
