from __future__ import annotations

import json
import socket
import struct
import sys
import tempfile
import threading
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS_DIR / "emulator"))

import guest_client
import mock_dbus_power


def _encode_method_call(
    serial: int,
    destination: str,
    path: str,
    interface: str,
    member: str,
) -> bytes:
    buf = bytearray(struct.pack("<BBBBIII", ord("l"), 1, 0, 1, 0, serial, 0))
    mock_dbus_power._push_header_string(buf, 1, ord("o"), path)
    mock_dbus_power._push_header_string(buf, 2, ord("s"), interface)
    mock_dbus_power._push_header_string(buf, 3, ord("s"), member)
    mock_dbus_power._push_header_string(buf, 6, ord("s"), destination)
    struct.pack_into("<I", buf, 12, len(buf) - 16)
    mock_dbus_power._pad(buf, 8)
    return bytes(buf)


def _decode_reply_frame(frame: bytes) -> tuple[int, int | None, str | None, bytes]:
    mtype = frame[1]
    body_len, _serial, fields_len = struct.unpack_from("<III", frame, 4)
    header_total = mock_dbus_power._align(16 + fields_len, 8)
    pos = 16
    fields_end = 16 + fields_len
    reply_serial = None
    signature = None
    while pos < fields_end:
        pos = mock_dbus_power._align(pos, 8)
        code = frame[pos]
        sig_len = frame[pos + 1]
        vsig = frame[pos + 2 : pos + 2 + sig_len]
        pos += 2 + sig_len + 1
        if vsig == b"u":
            pos = mock_dbus_power._align(pos, 4)
            val = struct.unpack_from("<I", frame, pos)[0]
            pos += 4
            if code == 5:
                reply_serial = val
        elif vsig == b"g":
            length = frame[pos]
            pos += 1
            val = frame[pos : pos + length].decode("ascii")
            pos += length + 1
            if code == 8:
                signature = val
        elif vsig in (b"s", b"o"):
            pos = mock_dbus_power._align(pos, 4)
            length = struct.unpack_from("<I", frame, pos)[0]
            pos += 4 + length + 1
        else:
            raise AssertionError(f"Unexpected header field signature: {vsig!r}")
    body = frame[header_total : header_total + body_len]
    return mtype, reply_serial, signature, body


def _read_dbus_frame(conn: socket.socket) -> bytes:
    hdr = mock_dbus_power._recv_exact(conn, 16)
    body_len, _serial, fields_len = struct.unpack_from("<III", hdr, 4)
    header_total = mock_dbus_power._align(16 + fields_len, 8)
    rest = mock_dbus_power._recv_exact(conn, header_total - 16 + body_len)
    return hdr + rest


class EmulatorAndPhysicalToolsTests(unittest.TestCase):
    def test_mock_dbus_power_encodings_and_constants(self) -> None:
        self.assertIn("goingToScreenSaver", mock_dbus_power.POWER_EVENTS)
        reply = mock_dbus_power.encode_reply(reply_serial=7, serial=1)
        self.assertTrue(reply.startswith(b"l\x02"))
        str_reply = mock_dbus_power.encode_string_reply(reply_serial=7, serial=2, value=":1.7")
        mtype, reply_serial, sig, body = _decode_reply_frame(str_reply)
        self.assertEqual(mtype, 2)
        self.assertEqual(reply_serial, 7)
        self.assertEqual(sig, "s")
        slen = struct.unpack_from("<I", body, 0)[0]
        self.assertEqual(body[4 : 4 + slen].decode("utf-8"), ":1.7")
        self.assertEqual(body[4 + slen], 0)
        err = mock_dbus_power.encode_error(reply_serial=7, serial=3, error_name="org.freedesktop.DBus.Error.Failed")
        self.assertTrue(err.startswith(b"l\x03"))

    def test_mock_dbus_power_hello_returns_unique_string_reply(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "dbus.sock"
            server = mock_dbus_power.MockDbusPowerServer(sock_path)
            try:
                names = []
                for req_serial in (1, 2):
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
                        conn.settimeout(3.0)
                        conn.connect(str(sock_path))
                        conn.sendall(b"\x00AUTH EXTERNAL 30\r\n")
                        self.assertTrue(mock_dbus_power._recv_crlf(conn).startswith(b"OK "))
                        conn.sendall(b"BEGIN\r\n")
                        conn.sendall(
                            _encode_method_call(
                                serial=req_serial,
                                destination="org.freedesktop.DBus",
                                path="/org/freedesktop/DBus",
                                interface="org.freedesktop.DBus",
                                member="Hello",
                            )
                        )
                        frame = _read_dbus_frame(conn)
                        mtype, reply_serial, sig, body = _decode_reply_frame(frame)
                        self.assertEqual(mtype, 2)
                        self.assertEqual(reply_serial, req_serial)
                        self.assertEqual(sig, "s")
                        self.assertGreaterEqual(len(body), 5)
                        slen = struct.unpack_from("<I", body, 0)[0]
                        self.assertEqual(len(body), 4 + slen + 1)
                        self.assertEqual(body[4 + slen], 0)
                        unique_name = body[4 : 4 + slen].decode("utf-8")
                        self.assertTrue(unique_name.startswith(":1."), unique_name)
                        names.append(unique_name)
                self.assertEqual(len(set(names)), 2)
                self.assertIsNone(server.error)
            finally:
                server.close()

    def test_guest_client_qmp_roundtrip_skips_async_events(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sock_path = Path(tmp) / "qmp.sock"
            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(sock_path))
            srv.listen(1)

            def serve() -> None:
                conn, _ = srv.accept()
                with conn:
                    r = conn.makefile("rb")
                    conn.sendall(b'{"QMP":{"version":{"qemu":{"major":9}}}}\n')
                    req1 = json.loads(r.readline().decode("utf-8"))
                    assert req1["execute"] == "qmp_capabilities"
                    conn.sendall(b'{"return":{}}\n')
                    req2 = json.loads(r.readline().decode("utf-8"))
                    assert req2["execute"] == "query-status"
                    conn.sendall(b'{"event":"STOP"}\n')
                    conn.sendall(b'{"return":{"running":true}}\n')

            t = threading.Thread(target=serve, daemon=True)
            t.start()
            try:
                guest = guest_client.EmulatorGuest(
                    ssh_helper=Path("/bin/true"),
                    ssh_key=Path("/dev/null"),
                    ssh_port=2222,
                    known_hosts=Path("/dev/null"),
                    qmp_socket=sock_path,
                )
                reply = guest.qmp_execute("query-status")
                self.assertEqual(reply, {"return": {"running": True}})
            finally:
                t.join(timeout=2)
                srv.close()


if __name__ == "__main__":
    unittest.main()
