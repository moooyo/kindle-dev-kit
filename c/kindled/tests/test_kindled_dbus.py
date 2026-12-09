#!/usr/bin/env python3
"""Integration test verifying kindled's persistent D-Bus connection reuse and
automatic reconnect after a dbus-daemon drop.
"""

from __future__ import annotations

import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time


def _encode_dbus_method_return(reply_serial: int, body: bytes = b"", sig: bytes = b"") -> bytes:
    """Build a minimal valid little-endian D-Bus 1.0 METHOD_RETURN message."""
    fields = bytearray()
    # Field 5 (REPLY_SERIAL, 'u')
    fields.extend(b"\x05\x01u\x00")
    fields.extend(struct.pack("<I", reply_serial))
    if sig:
        while len(fields) % 8 != 0:
            fields.append(0)
        # Field 8 (SIGNATURE, 'g')
        fields.extend(b"\x08\x01g\x00")
        fields.append(len(sig))
        fields.extend(sig)
        fields.append(0)
    header = bytearray(struct.pack("<BBBBIII", ord("l"), 2, 0, 1, len(body), reply_serial + 100, len(fields)))
    header.extend(fields)
    while len(header) % 8 != 0:
        header.append(0)
    header.extend(body)
    return bytes(header)


def _encode_dbus_string(s: str) -> bytes:
    raw = s.encode("utf-8")
    return struct.pack("<I", len(raw)) + raw + b"\x00"


def _recv_exact(conn: socket.socket, n: int) -> bytes | None:
    out = bytearray()
    while len(out) < n:
        chunk = conn.recv(n - len(out))
        if not chunk:
            return None
        out.extend(chunk)
    return bytes(out)


def _recv_line(conn: socket.socket) -> bytes | None:
    out = bytearray()
    while len(out) < 512:
        b = conn.recv(1)
        if not b:
            return None
        out.extend(b)
        if out.endswith(b"\r\n"):
            return bytes(out)
    return None


class MockDbusServer:
    def __init__(self, path: str) -> None:
        self.path = path
        self.accept_count = 0
        self.hello_count = 0
        self.touch_idle_count = 0
        self.stop_event = threading.Event()
        self.drop_current = threading.Event()
        self.lock = threading.Lock()
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        if os.path.exists(path):
            os.unlink(path)
        self.sock.bind(path)
        self.sock.listen(8)
        self.sock.settimeout(0.1)
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()

    def _serve(self) -> None:
        while not self.stop_event.is_set():
            try:
                conn, _ = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with self.lock:
                self.accept_count += 1
            self.drop_current.clear()
            self._handle_conn(conn)

    def _handle_conn(self, conn: socket.socket) -> None:
        try:
            conn.settimeout(0.2)
            # 1. Leading NUL byte + SASL AUTH EXTERNAL ...
            nul = _recv_exact(conn, 1)
            if nul != b"\x00":
                return
            auth_line = _recv_line(conn)
            if not auth_line or not auth_line.startswith(b"AUTH EXTERNAL "):
                return
            conn.sendall(b"OK 0123456789abcdef\r\n")
            begin_line = _recv_line(conn)
            if begin_line != b"BEGIN\r\n":
                return

            # 2. Service persistent D-Bus binary messages until drop or EOF.
            while not self.stop_event.is_set() and not self.drop_current.is_set():
                try:
                    hdr = _recv_exact(conn, 16)
                except socket.timeout:
                    continue
                if not hdr:
                    return
                _, _, _, _, body_len, serial, fields_len = struct.unpack("<BBBBIII", hdr)
                pad = (8 - (fields_len % 8)) % 8
                rest = _recv_exact(conn, fields_len + pad + body_len)
                if rest is None:
                    return
                if b"Hello" in rest:
                    with self.lock:
                        self.hello_count += 1
                    reply = _encode_dbus_method_return(serial, _encode_dbus_string(":1.42"), b"s")
                    conn.sendall(reply)
                elif b"settouchScreenSaverTimeoutInt" in rest:
                    with self.lock:
                        self.touch_idle_count += 1
                    reply = _encode_dbus_method_return(serial, struct.pack("<i", 0), b"i")
                    conn.sendall(reply)
        except OSError:
            pass
        finally:
            try:
                conn.close()
            except OSError:
                pass

    def close(self) -> None:
        self.stop_event.set()
        self.drop_current.set()
        try:
            self.sock.close()
        except OSError:
            pass
        self.thread.join(timeout=2.0)
        if os.path.exists(self.path):
            os.unlink(self.path)


def kindled_cmd(sock_path: str, cmd: str) -> str:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(2.0)
        s.connect(sock_path)
        s.sendall((cmd + "\n").encode("utf-8"))
        data = b""
        while not data.endswith(b"\n"):
            chunk = s.recv(512)
            if not chunk:
                break
            data += chunk
        return data.decode("utf-8").strip()


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: test_kindled_dbus.py /path/to/kindled", file=sys.stderr)
        return 2
    kindled_bin = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="kindled-dbus-") as tmp:
        dbus_sock = str(Path(tmp) / "dbus.sock")
        kd_sock = str(Path(tmp) / "kindled.sock")
        mock = MockDbusServer(dbus_sock)
        proc = subprocess.Popen(
            [
                kindled_bin,
                "--socket",
                kd_sock,
                "--fb",
                "/nonexistent/fb0",
                "--dbus-socket",
                dbus_sock,
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            deadline = time.monotonic() + 2.0
            while time.monotonic() < deadline:
                if os.path.exists(kd_sock):
                    try:
                        if kindled_cmd(kd_sock, "PING") == "PONG":
                            break
                    except OSError:
                        pass
                time.sleep(0.02)
            else:
                raise RuntimeError("kindled failed to answer PING")

            # 3 consecutive TOUCH_IDLE calls must reuse ONE persistent D-Bus socket!
            for _ in range(3):
                resp = kindled_cmd(kd_sock, "TOUCH_IDLE")
                assert resp == "OK", f"expected OK from TOUCH_IDLE, got {resp!r}"

            status = kindled_cmd(kd_sock, "STATUS")
            assert "touch_idle_count=3" in status, f"unexpected status: {status!r}"
            assert "dbus_connected=1" in status, f"expected dbus_connected=1: {status!r}"
            with mock.lock:
                assert mock.accept_count == 1, f"expected 1 persistent D-Bus connect, got {mock.accept_count}"
                assert mock.hello_count == 1, f"expected 1 Hello, got {mock.hello_count}"
                assert mock.touch_idle_count == 3, f"expected 3 touch_idle calls, got {mock.touch_idle_count}"

            # Drop server side of D-Bus connection to simulate dbus-daemon restart.
            mock.drop_current.set()
            time.sleep(0.25)

            # 4th TOUCH_IDLE must transparently reconnect and succeed!
            resp4 = kindled_cmd(kd_sock, "TOUCH_IDLE")
            assert resp4 == "OK", f"expected OK after D-Bus reconnect, got {resp4!r}"
            status2 = kindled_cmd(kd_sock, "STATUS")
            assert "touch_idle_count=4" in status2, f"unexpected status2: {status2!r}"
            assert "dbus_connected=1" in status2, f"expected dbus_connected=1 after reconnect: {status2!r}"
            with mock.lock:
                assert mock.accept_count == 2, f"expected 2 accepts after reconnect, got {mock.accept_count}"
                assert mock.hello_count == 2, f"expected 2 Hellos after reconnect, got {mock.hello_count}"
                assert mock.touch_idle_count == 4, f"expected 4 touch_idle calls, got {mock.touch_idle_count}"

            assert kindled_cmd(kd_sock, "SHUTDOWN").startswith("OK")
            proc.wait(timeout=2.0)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=2.0)
            mock.close()

    print("test_kindled_dbus: PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
