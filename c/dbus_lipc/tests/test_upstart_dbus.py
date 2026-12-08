#!/usr/bin/env python3
"""Integration tests for c/dbus_lipc/kindle_upstart_dbus using a mock Upstart D-Bus socket."""

from __future__ import annotations

import os
from pathlib import Path
import socket
import struct
import subprocess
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


def _dbus_variant_str(text: str) -> bytes:
    buf = bytearray()
    buf.append(1)
    buf.extend(b"s\x00")
    _dbus_str(buf, text)
    return bytes(buf)


def _hdr_field(buf: bytearray, code: int, sig: str, value: object) -> None:
    _align(buf, 8)
    buf.append(code)
    buf.append(len(sig))
    buf.extend(sig.encode("ascii"))
    buf.append(0)
    if sig == "u":
        _align(buf, 4)
        buf.extend(struct.pack("<I", int(value)))  # type: ignore[arg-type]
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
    if sig == "s":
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


class UpstartDbusTests(unittest.TestCase):
    CLI_BIN = Path(os.environ["KINDLE_UPSTART_TEST_CLI"])

    def _run_with_mock_server(
        self,
        mode: str,
        handler,
    ) -> tuple[subprocess.CompletedProcess[str], list[BaseException]]:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "upstart.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)
            errors: list[BaseException] = []

            def worker() -> None:
                try:
                    conn, _ = srv.accept()
                    with conn:
                        assert read_exact(conn, 1) == b"\x00"
                        assert read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
                        conn.sendall(b"OK upstartguid01\r\n")
                        assert read_sasl_line(conn) == b"BEGIN\r\n"
                        handler(conn)
                except EOFError:
                    pass
                except BaseException as exc:  # noqa: BLE001
                    errors.append(exc)
                finally:
                    srv.close()

            t = threading.Thread(target=worker, daemon=True)
            t.start()
            # Run with empty PATH so no `status`/`stop`/`start` subprocesses could succeed.
            clean_env = {"PATH": ""}
            proc = subprocess.run(
                [str(self.CLI_BIN), str(sock_path), mode],
                env=clean_env,
                capture_output=True,
                text=True,
                timeout=5,
            )
            t.join(timeout=5)
            return proc, errors

    def test_statusbar_status_stop_start_lifecycle(self) -> None:
        state = {"running": True}
        reply_serial = 100

        def next_ser() -> int:
            nonlocal reply_serial
            reply_serial += 1
            return reply_serial

        def handler(conn: socket.socket) -> None:
            while True:
                call = read_dbus_call(conn)
                iface = call["interface"]
                member = call["member"]
                path = call["path"]
                ser = call["serial"]

                if iface == "com.ubuntu.Upstart0_6" and member == "GetJobByName":
                    assert path == "/com/ubuntu/Upstart"
                    assert call["arg_s"] == "statusbar"
                    body = bytearray()
                    _dbus_str(body, "/com/ubuntu/Upstart/jobs/statusbar")
                    conn.sendall(
                        encode_frame(2, next_ser(), [(5, "u", ser), (8, "g", "o")], bytes(body))
                    )
                elif iface == "com.ubuntu.Upstart0_6.Job" and member == "GetInstanceByName":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar"
                    assert call["arg_as"] == []
                    if not state["running"]:
                        conn.sendall(
                            encode_frame(
                                3,
                                next_ser(),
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
                                2, next_ser(), [(5, "u", ser), (8, "g", "o")], bytes(body)
                            )
                        )
                elif iface == "org.freedesktop.DBus.Properties" and member == "Get":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar/_"
                    assert call["arg_ss"] == ("com.ubuntu.Upstart0_6.Instance", "state")
                    val = "running" if state["running"] else "waiting"
                    conn.sendall(
                        encode_frame(
                            2,
                            next_ser(),
                            [(5, "u", ser), (8, "g", "v")],
                            _dbus_variant_str(val),
                        )
                    )
                elif iface == "com.ubuntu.Upstart0_6.Instance" and member == "Stop":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar/_"
                    assert call["arg_b"] is True
                    state["running"] = False
                    conn.sendall(encode_frame(2, next_ser(), [(5, "u", ser)]))
                elif iface == "com.ubuntu.Upstart0_6.Job" and member == "Start":
                    assert path == "/com/ubuntu/Upstart/jobs/statusbar"
                    assert call["arg_asb"] == ([], True)
                    state["running"] = True
                    body = bytearray()
                    _dbus_str(body, "/com/ubuntu/Upstart/jobs/statusbar/_")
                    conn.sendall(
                        encode_frame(2, next_ser(), [(5, "u", ser), (8, "g", "o")], bytes(body))
                    )
                else:
                    raise AssertionError(f"unexpected call: {call}")

        proc, errors = self._run_with_mock_server("lifecycle", handler)
        self.assertEqual(errors, [])
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(
            proc.stdout.strip().splitlines(),
            [
                "status0=running",
                "stop=ok",
                "status1=waiting",
                "start=ok",
                "status2=running",
            ],
        )

    def test_named_instance_lookup(self) -> None:
        def handler(conn: socket.socket) -> None:
            c0 = read_dbus_call(conn)
            assert c0["member"] == "GetJobByName" and c0["arg_s"] == "tty"
            b0 = bytearray()
            _dbus_str(b0, "/com/ubuntu/Upstart/jobs/tty")
            conn.sendall(encode_frame(2, 10, [(5, "u", c0["serial"]), (8, "g", "o")], bytes(b0)))

            c1 = read_dbus_call(conn)
            assert c1["member"] == "GetInstanceByName" and c1["arg_as"] == ["tty1"]
            b1 = bytearray()
            _dbus_str(b1, "/com/ubuntu/Upstart/jobs/tty/tty1")
            conn.sendall(encode_frame(2, 11, [(5, "u", c1["serial"]), (8, "g", "o")], bytes(b1)))

        proc, errors = self._run_with_mock_server("named_inst", handler)
        self.assertEqual(errors, [])
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(
            proc.stdout.strip().splitlines(),
            [
                "job=/com/ubuntu/Upstart/jobs/tty",
                "inst=/com/ubuntu/Upstart/jobs/tty/tty1",
            ],
        )

    def test_unknown_job_error(self) -> None:
        def handler(conn: socket.socket) -> None:
            for idx in range(3):
                call = read_dbus_call(conn)
                assert call["member"] == "GetJobByName" and call["arg_s"] == "nonexistent"
                conn.sendall(
                    encode_frame(
                        3,
                        20 + idx,
                        [
                            (4, "s", "com.ubuntu.Upstart0_6.Error.UnknownJob"),
                            (5, "u", call["serial"]),
                        ],
                    )
                )

        proc, errors = self._run_with_mock_server("unknown", handler)
        self.assertEqual(errors, [])
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(
            proc.stdout.strip().splitlines(),
            ["status_ok=0", "stop_ok=0", "start_ok=0"],
        )

    def test_timeout_on_stalled_upstart_server(self) -> None:
        def handler(conn: socket.socket) -> None:
            _ = read_dbus_call(conn)
            # Stall past the client's 250ms deadline without replying.
            time.sleep(0.6)

        t0 = time.monotonic()
        proc, errors = self._run_with_mock_server("timeout", handler)
        elapsed = time.monotonic() - t0
        self.assertEqual(errors, [])
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), "timeout_ok=0")
        self.assertLess(elapsed, 2.0)


if __name__ == "__main__":
    unittest.main()
