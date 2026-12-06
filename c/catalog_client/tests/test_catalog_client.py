import http.server
import json
import os
from pathlib import Path
import socketserver
import subprocess
import tempfile
import threading
import unittest


ROOT = Path(__file__).resolve().parents[1]
CLIENT_SRC = ROOT / "kindle_catalog_client.c"
MOCK_SRC = ROOT / "tests" / "mock_libs.c"
TEST_UUID = "12345678-1234-5678-9abc-def012345678"


class CatalogClientTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmpdir = tempfile.TemporaryDirectory()
        self.base = Path(self.tmpdir.name)
        self.doc = self.base / "DemoApp.sh"
        self.doc.write_text("#!/bin/sh\necho demo\n", encoding="utf-8")
        st = self.doc.stat()
        self.state = {
            "last_access": 1700000000,
            "display_tags": [],
            "mod_time": int(st.st_mtime),
            "size": st.st_size,
            "changes": [],
            "reject_change": False,
        }

        state = self.state
        doc_path = str(self.doc)

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8")
                payload = json.loads(raw)
                if self.headers.get("AuthToken") != "mock-session-token-123":
                    self.send_response(401)
                    self.end_headers()
                    return
                if self.path == "/query":
                    body = json.dumps({
                        "values": [{
                            "uuid": TEST_UUID,
                            "location": doc_path,
                            "mimeType": "text/x-shellscript",
                            "modificationTime": state["mod_time"],
                            "contentSize": state["size"],
                            "lastAccess": state["last_access"],
                            "displayTags": state["display_tags"],
                        }]
                    }).encode("utf-8")
                elif self.path == "/change":
                    state["changes"].append(payload)
                    if state["reject_change"]:
                        body = json.dumps({"ok": False, "type": "ChangeResponse", "changes": 0}).encode("utf-8")
                    else:
                        update = payload["commands"][0]["update"]
                        state["last_access"] = int(update["lastAccess"])
                        body = json.dumps({"ok": True, "type": "ChangeResponse", "changes": 1}).encode("utf-8")
                else:
                    self.send_response(404)
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        class Server(socketserver.TCPServer):
            allow_reuse_address = True

        self.server = Server(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

        cc = os.environ.get("CC", "cc")
        self.mock_so = self.base / "libmock.so"
        subprocess.run(
            [cc, "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIC", "-shared", str(MOCK_SRC), "-o", str(self.mock_so)],
            check=True,
        )
        self.client_bin = self.base / "catalog_client"
        subprocess.run(
            [
                cc, "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
                f'-DKINDLE_CATALOG_DOCUMENT_PATH="{self.doc}"',
                f"-DCATALOG_PORT={self.port}",
                f'-DCATALOG_JSON_LIBRARY="{self.mock_so}"',
                f'-DCATALOG_UTILS_LIBRARY="{self.mock_so}"',
                str(CLIENT_SRC), "-ldl", "-lm", "-o", str(self.client_bin),
            ],
            check=True,
        )

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.tmpdir.cleanup()

    def run_client(self, flag: str, env_extra=None):
        env = os.environ.copy()
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            [str(self.client_bin), flag],
            capture_output=True,
            text=True,
            env=env,
            timeout=5,
        )

    def test_probe_touch_quiet_and_notify_protocol(self) -> None:
        probe = self.run_client("--probe")
        self.assertEqual(probe.returncode, 0, probe.stdout + probe.stderr)
        self.assertEqual(json.loads(probe.stdout)["stage"], "complete")

        touch = self.run_client("--touch-quiet")
        self.assertEqual(touch.returncode, 0, touch.stdout + touch.stderr)
        self.assertTrue(self.state["changes"][-1].get("noNotify"))
        self.assertGreater(self.state["last_access"], 1700000000)

        proto = self.run_client("--notify-protocol")
        self.assertEqual(proto.returncode, 0, proto.stdout + proto.stderr)
        self.assertEqual(proto.stdout.strip(), "NOTIFIED")

    def test_rejects_new_tag_and_bad_token(self) -> None:
        self.state["display_tags"] = ["NEW"]
        res = self.run_client("--probe")
        self.assertEqual(res.returncode, 1)
        self.assertEqual(json.loads(res.stdout)["stage"], "new-item-fallback")

        self.state["display_tags"] = []
        bad_tok = self.run_client("--probe", {"MOCK_SESSION_TOKEN": "bad token\r\n"})
        self.assertEqual(bad_tok.returncode, 1)
        self.assertEqual(json.loads(bad_tok.stdout)["stage"], "token-format")


if __name__ == "__main__":
    unittest.main()
