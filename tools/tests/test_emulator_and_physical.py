import json
import socket
import sys
import tempfile
import threading
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS_DIR / "emulator"))

import guest_client
import mock_dbus_power


class EmulatorAndPhysicalToolsTests(unittest.TestCase):
    def test_mock_dbus_power_encodings_and_constants(self) -> None:
        self.assertIn("goingToScreenSaver", mock_dbus_power.POWER_EVENTS)
        reply = mock_dbus_power.encode_reply(reply_serial=7, serial=1)
        self.assertTrue(reply.startswith(b"l\x02"))
        err = mock_dbus_power.encode_error(reply_serial=7, serial=2, error_name="org.freedesktop.DBus.Error.Failed")
        self.assertTrue(err.startswith(b"l\x03"))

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
