#!/usr/bin/env python3
"""Integration tests for c/dbus_lipc/kindle_power_observer over a local mock D-Bus socket."""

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


def _sig_frame(serial: int, iface: str, member: str) -> bytes:
    return encode_frame(
        4,
        serial,
        [(1, "o", "/default"), (2, "s", iface), (3, "s", member)],
    )


class PowerObserverTests(unittest.TestCase):
    CLI_BIN = Path(os.environ["KINDLE_POWER_OBS_TEST_CLI"])

    def _run_with_server(self, mode: str, handler) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "dbus.sock"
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
                        conn.sendall(b"OK 0123456789abcdef\r\n")
                        assert read_sasl_line(conn) == b"BEGIN\r\n"
                        hello = read_dbus_call(conn)
                        body = bytearray()
                        _dbus_str(body, ":1.42")
                        conn.sendall(
                            encode_frame(
                                2, 100, [(5, "u", hello["serial"]), (8, "g", "s")], bytes(body)
                            )
                        )
                        handler(conn)
                except BaseException as exc:  # noqa: BLE001
                    errors.append(exc)
                finally:
                    srv.close()

            t = threading.Thread(target=worker, daemon=True)
            t.start()
            proc = subprocess.run(
                [str(self.CLI_BIN), str(sock_path), mode],
                capture_output=True,
                text=True,
                timeout=5,
            )
            t.join(timeout=5)
            self.assertEqual(errors, [])
            return proc

    def test_coalesced_signals_filtering_and_eof(self) -> None:
        def handler(conn: socket.socket) -> None:
            calls = [read_dbus_call(conn) for _ in range(5)]
            members = [str(c.get("arg_s", "")) for c in calls]
            for ev in (
                "goingToScreenSaver",
                "outOfScreenSaver",
                "exitingScreenSaver",
                "wakeupFromSuspend",
                "usbConfigured",
            ):
                assert any(f"member='{ev}'" in m for m in members), f"missing {ev}"

            # Interleave NameAcquired + goingToScreenSaver mid-AddMatch handshake.
            conn.sendall(
                _sig_frame(200, "org.freedesktop.DBus", "NameAcquired")
                + _sig_frame(201, "com.lab126.powerd", "goingToScreenSaver")
                + b"".join(
                    encode_frame(2, 110 + i, [(5, "u", c["serial"])])
                    for i, c in enumerate(reversed(calls))
                )
            )
            # Send coalesced burst in a single sendall: unrelated interface,
            # unknown member, unsolicited non-signal frame, then 3 real events, then EOF.
            burst = (
                _sig_frame(202, "com.lab126.other", "outOfScreenSaver")
                + _sig_frame(203, "com.lab126.powerd", "unknownSignal")
                + encode_frame(2, 204, [(5, "u", 9999)])
                + _sig_frame(205, "com.lab126.powerd", "outOfScreenSaver")
                + _sig_frame(206, "com.lab126.powerd", "exitingScreenSaver")
                + _sig_frame(207, "com.lab126.powerd", "usbConfigured")
            )
            conn.sendall(burst)

        proc = self._run_with_server("coalesced", handler)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(
            proc.stdout.strip().splitlines(),
            [
                "fd_ok=1",
                "queued_interrupt=1",
                "ev=goingToScreenSaver",
                "ev=outOfScreenSaver",
                "ev=exitingScreenSaver",
                "ev=usbConfigured",
                "eof",
            ],
        )

    def test_shared_lipc_query_preserves_interleaved_and_nonblocking_coalesced_signals(self) -> None:
        def handler(conn: socket.socket) -> None:
            calls = [read_dbus_call(conn) for _ in range(4)]
            for i, c in enumerate(calls):
                conn.sendall(encode_frame(2, 120 + i, [(5, "u", c["serial"])]))

            q = read_dbus_call(conn)
            assert q["member"] == "getstateStr"
            # Interleave goingToScreenSaver BEFORE the LIPC reply, then send an
            # unsolicited non-signal + unsubscribed wakeupFromSuspend + coalesced
            # outOfScreenSaver + exitingScreenSaver right after the reply.
            body = bytearray(struct.pack("<I", 0))
            _dbus_str(body, "active")
            conn.sendall(
                _sig_frame(300, "com.lab126.powerd", "goingToScreenSaver")
                + encode_frame(2, 301, [(5, "u", q["serial"]), (8, "g", "us")], bytes(body))
                + encode_frame(2, 302, [(5, "u", 8888)])
                + _sig_frame(303, "com.lab126.powerd", "wakeupFromSuspend")
                + _sig_frame(304, "com.lab126.powerd", "outOfScreenSaver")
                + _sig_frame(305, "com.lab126.powerd", "exitingScreenSaver")
            )
            time.sleep(0.15)

        proc = self._run_with_server("shared_query", handler)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(
            proc.stdout.strip().splitlines(),
            [
                "state=active",
                "has_queued=1",
                "has_sleep_interrupt=1",
                "drained=goingToScreenSaver",
                "drained=outOfScreenSaver",
                "drained=exitingScreenSaver",
                "end=0",
            ],
        )

    def test_add_match_error_rejects_connection_cleanly(self) -> None:
        def handler(conn: socket.socket) -> None:
            calls = [read_dbus_call(conn) for _ in range(4)]
            conn.sendall(
                encode_frame(
                    3,
                    150,
                    [(4, "s", "org.freedesktop.DBus.Error.AccessDenied"), (5, "u", calls[0]["serial"])],
                )
            )
            for i, c in enumerate(calls[1:], start=151):
                conn.sendall(encode_frame(2, i, [(5, "u", c["serial"])]))

        proc = self._run_with_server("add_match_err", handler)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), "connected=0 fd=-1")


if __name__ == "__main__":
    unittest.main()
