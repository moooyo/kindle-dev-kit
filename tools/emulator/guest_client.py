"""Shared SSH/SCP + QMP guest controller for isolated Kindle firmware emulators.

Provides a zero-dependency Python helper that unifies guest command execution,
bounded file transfer, SHA-256 verification, and QMP touch/key injection across
Kindle apps running against QEMU ARM firmware guests on `test-env`.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
import shlex
import socket
import subprocess


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


class EmulatorGuest:
    """Thin controller for an isolated QEMU Kindle firmware guest."""

    def __init__(
        self,
        *,
        ssh_helper: Path,
        ssh_key: Path,
        ssh_port: int,
        known_hosts: Path,
        host_key_alias: str = "kindle-emu",
        qmp_socket: Path | None = None,
    ) -> None:
        self.ssh_helper = ssh_helper
        self.ssh_key = ssh_key
        self.ssh_port = ssh_port
        self.known_hosts = known_hosts
        self.host_key_alias = host_key_alias
        self.qmp_socket = qmp_socket

    def run(
        self,
        *command: str,
        timeout: int = 30,
        check: bool = True,
    ) -> subprocess.CompletedProcess[bytes]:
        return subprocess.run(
            [str(self.ssh_helper), shlex.join(command)],
            capture_output=True,
            check=check,
            timeout=timeout,
        )

    def push_file(
        self,
        local_path: Path,
        guest_path: str,
        *,
        mode: str | None = None,
        verify_sha256: bool = True,
        timeout: int = 120,
    ) -> str:
        expected = file_sha256(local_path)
        scp_cmd = [
            "scp",
            "-O",
            "-i",
            str(self.ssh_key),
            "-P",
            str(self.ssh_port),
            "-o",
            "BatchMode=yes",
            "-o",
            f"UserKnownHostsFile={self.known_hosts}",
            "-o",
            f"HostKeyAlias={self.host_key_alias}",
            str(local_path),
            f"root@127.0.0.1:{guest_path}",
        ]
        subprocess.run(scp_cmd, check=True, capture_output=True, timeout=timeout)
        if mode is not None:
            self.run("chmod", mode, guest_path, timeout=15)
        if verify_sha256:
            observed = self.run("sha256sum", guest_path, timeout=30).stdout.decode().split()[0]
            if observed != expected:
                raise RuntimeError(
                    f"Guest checksum mismatch for {guest_path}: {observed} != {expected}"
                )
        return expected

    def qmp_execute(self, command: str, arguments: dict[str, object] | None = None) -> dict[str, object]:
        """Send a single QMP command over the guest Unix socket and return its reply."""
        if self.qmp_socket is None:
            raise RuntimeError("No QMP socket configured for this emulator guest")
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(10.0)
            sock.connect(str(self.qmp_socket))
            reader = sock.makefile("rb")
            greeting = json.loads(reader.readline().decode("utf-8"))
            if "QMP" not in greeting:
                raise RuntimeError(f"Unexpected QMP greeting: {greeting!r}")
            sock.sendall(b'{"execute":"qmp_capabilities"}\n')
            cap_reply = json.loads(reader.readline().decode("utf-8"))
            if "error" in cap_reply:
                raise RuntimeError(f"qmp_capabilities failed: {cap_reply!r}")
            payload: dict[str, object] = {"execute": command}
            if arguments is not None:
                payload["arguments"] = arguments
            sock.sendall((json.dumps(payload) + "\n").encode("utf-8"))
            while True:
                line = reader.readline()
                if not line:
                    raise RuntimeError("QMP socket closed before returning command reply")
                msg = json.loads(line.decode("utf-8"))
                if "event" in msg:
                    continue
                if "error" in msg:
                    raise RuntimeError(f"QMP {command} failed: {msg!r}")
                return msg
