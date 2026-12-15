"""Newline-delimited JSON over a Unix socket between the daemon and GUI/CLI."""

from __future__ import annotations

import json
import logging
import os
import socket
import socketserver
import threading
from pathlib import Path

log = logging.getLogger(__name__)

SYSTEM_SOCKET = "/run/lconnect/lconnect.sock"


def socket_candidates() -> list[str]:
    out = []
    env = os.environ.get("LCONNECT_SOCKET")
    if env:
        out.append(env)
    xdg = os.environ.get("XDG_RUNTIME_DIR")
    if xdg:
        out.append(os.path.join(xdg, "lconnect.sock"))
    out.append(SYSTEM_SOCKET)
    out.append(f"/tmp/lconnect-{os.getuid()}.sock")
    return out


def server_socket_path() -> str:
    env = os.environ.get("LCONNECT_SOCKET")
    if env:
        return env
    xdg = os.environ.get("XDG_RUNTIME_DIR")
    if xdg and os.access(xdg, os.W_OK):
        return os.path.join(xdg, "lconnect.sock")
    if os.access(os.path.dirname(SYSTEM_SOCKET), os.W_OK):
        return SYSTEM_SOCKET
    return f"/tmp/lconnect-{os.getuid()}.sock"


class _Handler(socketserver.StreamRequestHandler):
    def handle(self) -> None:
        for line in self.rfile:
            line = line.strip()
            if not line:
                continue
            try:
                req = json.loads(line)
                resp = self.server.dispatch(req)  # type: ignore[attr-defined]
            except Exception as exc:  # noqa: BLE001 - report every failure to the client
                log.exception("IPC request failed")
                resp = {"ok": False, "error": str(exc)}
            self.wfile.write((json.dumps(resp, default=str) + "\n").encode())
            self.wfile.flush()


class _Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    allow_reuse_address = True


class IpcServer:
    def __init__(self, dispatch) -> None:
        self.path = server_socket_path()
        self.dispatch = dispatch
        self.server: _Server | None = None
        self.thread: threading.Thread | None = None

    def start(self) -> None:
        p = Path(self.path)
        p.parent.mkdir(parents=True, exist_ok=True)
        if p.exists():
            # refuse to start twice
            try:
                IpcClient(self.path, timeout=1).call("ping")
                raise RuntimeError(f"another lconnect daemon is already listening on {self.path}")
            except OSError:
                p.unlink()
        old = os.umask(0o117)  # socket mode 0660: owner and group
        try:
            self.server = _Server(self.path, _Handler)
        finally:
            os.umask(old)
        self.server.dispatch = self.dispatch  # type: ignore[attr-defined]
        self.thread = threading.Thread(target=self.server.serve_forever, name="ipc", daemon=True)
        self.thread.start()

    def stop(self) -> None:
        if self.server:
            self.server.shutdown()
            self.server.server_close()
            try:
                os.unlink(self.path)
            except OSError:
                pass


class DaemonNotRunning(ConnectionError):
    pass


class IpcClient:
    def __init__(self, path: str | None = None, timeout: float = 10) -> None:
        self.path = path
        self.timeout = timeout

    def _connect(self) -> socket.socket:
        paths = [self.path] if self.path else socket_candidates()
        last: Exception | None = None
        for p in paths:
            if not os.path.exists(p):
                continue
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(self.timeout)
            try:
                s.connect(p)
                self.path = p
                return s
            except OSError as exc:
                last = exc
                s.close()
        raise DaemonNotRunning(f"lconnect daemon is not running ({last or 'no socket found'})")

    def call(self, cmd: str, **kwargs) -> dict:
        with self._connect() as s:
            s.sendall((json.dumps({"cmd": cmd, **kwargs}) + "\n").encode())
            buf = b""
            while not buf.endswith(b"\n"):
                chunk = s.recv(65536)
                if not chunk:
                    break
                buf += chunk
        resp = json.loads(buf)
        if not resp.get("ok"):
            raise RuntimeError(resp.get("error", "daemon error"))
        return resp
