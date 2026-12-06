#!/usr/bin/env python3
"""Integration tests for c/native_query/kindle_startup_snapshot.c."""

from __future__ import annotations

import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import threading
import unittest


KIT_ROOT = Path(__file__).resolve().parents[3]


def _align(buf: bytearray, n: int) -> None:
    while len(buf) % n != 0:
        buf.append(0)


def _dbus_str(buf: bytearray, text: str) -> None:
    raw = text.encode("utf-8")
    _align(buf, 4)
    buf.extend(struct.pack("<I", len(raw)))
    buf.extend(raw)
    buf.append(0)


def _encode_frame(
    mtype: int, serial: int, fields: list[tuple[int, str, object]], body: bytes = b""
) -> bytes:
    arr = bytearray()
    for code, sig, val in fields:
        _align(arr, 8)
        arr.append(code)
        arr.append(len(sig))
        arr.extend(sig.encode("ascii"))
        arr.append(0)
        if sig == "u":
            _align(arr, 4)
            arr.extend(struct.pack("<I", int(val)))
        elif sig in ("s", "o"):
            _dbus_str(arr, str(val))
        elif sig == "g":
            raw = str(val).encode("ascii")
            arr.append(len(raw))
            arr.extend(raw)
            arr.append(0)
    hdr = bytearray(struct.pack("<BBBBIII", ord("l"), mtype, 0, 1, len(body), serial, len(arr)))
    hdr.extend(arr)
    _align(hdr, 8)
    hdr.extend(body)
    return bytes(hdr)


def _read_exact(conn: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError("EOF")
        buf.extend(chunk)
    return bytes(buf)


def _read_sasl_line(conn: socket.socket) -> bytes:
    buf = bytearray()
    while not buf.endswith(b"\r\n"):
        buf.extend(_read_exact(conn, 1))
    return bytes(buf)


def _read_call(conn: socket.socket) -> dict[str, object]:
    hdr = _read_exact(conn, 16)
    _, mtype, _, _, body_len, serial, fields_len = struct.unpack("<BBBBIII", hdr)
    fields_padded = (fields_len + 7) & ~7
    payload = _read_exact(conn, fields_padded + body_len)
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
            if code == 3:
                meta["member"] = val
        elif vsig == "g":
            slen = payload[pos]
            pos += 1
            pos += slen + 1
        elif vsig == "u":
            pos = (pos + 3) & ~3
            pos += 4
    return meta


class MockBus:
    def __init__(self, sock: Path, replies: dict[str, str]) -> None:
        self.replies = replies
        self._stop = threading.Event()
        self._srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._srv.bind(str(sock))
        self._srv.listen(2)
        self._srv.settimeout(0.2)
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()

    def _run(self) -> None:
        seq = 100
        while not self._stop.is_set():
            try:
                conn, _ = self._srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                try:
                    assert _read_exact(conn, 1) == b"\x00"
                    assert _read_sasl_line(conn).startswith(b"AUTH EXTERNAL ")
                    conn.sendall(b"OK 1234\r\n")
                    assert _read_sasl_line(conn) == b"BEGIN\r\n"
                    while not self._stop.is_set():
                        call = _read_call(conn)
                        member = str(call.get("member", ""))
                        seq += 1
                        if member == "Hello":
                            body = bytearray()
                            _dbus_str(body, ":1.5")
                            conn.sendall(
                                _encode_frame(2, seq, [(5, "u", call["serial"]), (8, "g", "s")], bytes(body))
                            )
                        elif member in self.replies:
                            body = bytearray(struct.pack("<I", 0))
                            _dbus_str(body, self.replies[member])
                            conn.sendall(
                                _encode_frame(2, seq, [(5, "u", call["serial"]), (8, "g", "us")], bytes(body))
                            )
                        else:
                            conn.sendall(
                                _encode_frame(3, seq, [(4, "s", "com.lab126.Err"), (5, "u", call["serial"])])
                            )
                except (EOFError, OSError):
                    pass

    def close(self) -> None:
        self._stop.set()
        try:
            self._srv.close()
        except OSError:
            pass
        self._thread.join(timeout=2.0)


class StartupSnapshotTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._tmp = tempfile.TemporaryDirectory(prefix="kit-ss-test-")
        cls.cli = Path(cls._tmp.name) / "test_ss_cli"
        subprocess.run(
            [
                "cc",
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I",
                str(KIT_ROOT / "c/dbus_lipc"),
                "-I",
                str(KIT_ROOT / "c/native_query"),
                str(KIT_ROOT / "c/native_query/tests/test_startup_snapshot_cli.c"),
                str(KIT_ROOT / "c/native_query/kindle_startup_snapshot.c"),
                str(KIT_ROOT / "c/native_query/kindle_native_query.c"),
                str(KIT_ROOT / "c/native_query/kindle_evdev_probe.c"),
                str(KIT_ROOT / "c/dbus_lipc/kindle_dbus.c"),
                "-o",
                str(cls.cli),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls._tmp.cleanup()

    def _run_case(
        self,
        *,
        profile: str,
        wm_state: str,
        sensor: bool,
        fb_rot: int,
        flags: str,
        replies: dict[str, str],
    ) -> dict[str, str]:
        with tempfile.TemporaryDirectory(prefix="kit-ss-case-") as tmp:
            root = Path(tmp)
            proc_dir = root / "proc"
            dev_dir = root / "dev"
            sys_dir = root / "sys"
            proc_dir.mkdir()
            dev_dir.mkdir()
            sys_dir.mkdir()
            if wm_state != "none":
                p = proc_dir / "4242"
                p.mkdir()
                ch = "T" if wm_state == "stopped" else "S"
                (p / "stat").write_text(
                    f"4242 (awesome) {ch} 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 123 0 0\n",
                    encoding="utf-8",
                )
            if sensor:
                (dev_dir / "event0").write_text("8 1000000 bma4xy_feature\n", encoding="utf-8")
            sock = root / "d.sock"
            bus = MockBus(sock, replies)
            try:
                res = subprocess.run(
                    [
                        str(self.cli),
                        str(sock),
                        profile,
                        str(proc_dir),
                        str(dev_dir),
                        str(sys_dir),
                        str(fb_rot),
                        flags,
                    ],
                    capture_output=True,
                    text=True,
                    timeout=5,
                    check=True,
                )
            finally:
                bus.close()
            out: dict[str, str] = {}
            for line in res.stdout.splitlines():
                k, _, v = line.partition("=")
                out[k] = v
            return out

    def test_scribe_with_trusted_sensor_maps_landscape_and_y8inv(self) -> None:
        got = self._run_case(
            profile="scribe",
            wm_state="running",
            sensor=True,
            fb_rot=2,
            flags="cover,theme",
            replies={
                "getloadStr": "splash screensaver",
                "getepdcModeStr": "Y8INV",
                "getstateStr": "active",
                "getaccelerometerStr": "L",
            },
        )
        self.assertEqual(got, {
            "wm_state": "running",
            "wm_count": "1",
            "cover_sleep": "1",
            "power_active": "1",
            "epdc": "Y8INV",
            "portrait": "U:2",
        })

    def test_fixed_device_and_ad_screensaver_rejection(self) -> None:
        got = self._run_case(
            profile="pw6",
            wm_state="running",
            sensor=False,
            fb_rot=1,
            flags="cover,theme",
            replies={
                "getloadStr": "ad_screensaver",
                "getepdcModeStr": "Y8",
                "getstateStr": "active",
            },
        )
        self.assertEqual(got, {
            "wm_state": "running",
            "wm_count": "1",
            "cover_sleep": "0",
            "power_active": "1",
            "epdc": "Y8",
            "portrait": "FIXED:1",
        })

    def test_stopped_wm_skips_theme_and_portrait_queries(self) -> None:
        got = self._run_case(
            profile="scribe",
            wm_state="stopped",
            sensor=True,
            fb_rot=0,
            flags="cover,theme",
            replies={"getloadStr": "screensaver"},
        )
        self.assertEqual(got, {
            "wm_state": "stopped",
            "wm_count": "1",
            "cover_sleep": "1",
            "power_active": "-1",
            "epdc": "",
            "portrait": "",
        })

    def test_inactive_power_rejects_portrait_but_keeps_epdc_and_cover(self) -> None:
        got = self._run_case(
            profile="scribe",
            wm_state="running",
            sensor=True,
            fb_rot=0,
            flags="cover,theme",
            replies={
                "getloadStr": "screensaver",
                "getepdcModeStr": "Y8",
                "getstateStr": "screenSaver",
            },
        )
        self.assertEqual(got, {
            "wm_state": "running",
            "wm_count": "1",
            "cover_sleep": "1",
            "power_active": "0",
            "epdc": "Y8",
            "portrait": "",
        })

    def test_strict_blanket_skip_wm_and_verify_epdc(self) -> None:
        got = self._run_case(
            profile="scribe",
            wm_state="none",
            sensor=False,
            fb_rot=3,
            flags="cover,theme,skip_wm,strict_blanket,verify_epdc,force_sensor",
            replies={
                "getloadStr": "screensaver adviewer",
                "getepdcModeStr": "Y8INV",
                "getstateStr": "active",
                "getaccelerometerStr": "R",
            },
        )
        self.assertEqual(got, {
            "wm_state": "running",
            "wm_count": "0",
            "cover_sleep": "0",
            "power_active": "1",
            "epdc": "Y8INV",
            "portrait": "D:3",
        })


if __name__ == "__main__":
    unittest.main()
