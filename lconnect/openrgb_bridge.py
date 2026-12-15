"""OpenRGB SDK client for non-Lian Li RGB hardware (RAM, motherboard, GPU,
keyboard, mouse...). Requires OpenRGB running with its SDK server enabled
(``openrgb --server``; on NixOS ``services.hardware.openrgb.enable = true``).
"""

from __future__ import annotations

import logging
import threading
import time

log = logging.getLogger(__name__)

try:
    from openrgb import OpenRGBClient
    from openrgb.utils import RGBColor
except ImportError:  # pragma: no cover - optional dependency
    OpenRGBClient = None
    RGBColor = None


def device_id(name: str) -> str:
    return f"openrgb:{name}"


class OpenRGBBridge:
    RETRY = 10.0

    def __init__(self, host: str = "127.0.0.1", port: int = 6742) -> None:
        self.host, self.port = host, port
        self.client = None
        self.error: str | None = None
        self._last_try = 0.0
        self._lock = threading.RLock()
        self._direct: set[str] = set()

    @property
    def available(self) -> bool:
        return OpenRGBClient is not None

    def connect(self) -> bool:
        with self._lock:
            if self.client is not None:
                return True
            if not self.available:
                self.error = "openrgb-python is not installed"
                return False
            if time.monotonic() - self._last_try < self.RETRY:
                return False
            self._last_try = time.monotonic()
            try:
                self.client = OpenRGBClient(self.host, self.port, name="LConnect")
                self.error = None
                self._direct.clear()
                log.info("Connected to OpenRGB at %s:%d (%d devices)", self.host, self.port, len(self.client.devices))
                return True
            except Exception as exc:  # noqa: BLE001 - connection refused, protocol errors...
                self.client = None
                self.error = f"OpenRGB not reachable at {self.host}:{self.port} ({exc})"
                log.debug(self.error)
                return False

    def disconnect(self) -> None:
        with self._lock:
            if self.client:
                try:
                    self.client.disconnect()
                except Exception:  # noqa: BLE001
                    pass
            self.client = None

    def devices(self) -> list[dict]:
        if not self.connect():
            return []
        with self._lock:
            try:
                return [
                    {
                        "id": device_id(d.name),
                        "name": d.name,
                        "type": str(getattr(d.type, "name", d.type)).lower(),
                        "leds": len(d.leds),
                        "zones": [len(z.leds) for z in d.zones] or [len(d.leds)],
                        "modes": [m.name for m in d.modes],
                    }
                    for d in self.client.devices
                ]
            except Exception as exc:  # noqa: BLE001
                self._fail(exc)
                return []

    def _find(self, dev_id: str):
        for d in self.client.devices:
            if device_id(d.name) == dev_id:
                return d
        return None

    def _fail(self, exc: Exception) -> None:
        self.error = f"OpenRGB connection lost ({exc})"
        log.warning(self.error)
        self.disconnect()

    def show(self, dev_id: str, colors: list[tuple[int, int, int]]) -> None:
        if not self.connect():
            return
        with self._lock:
            try:
                dev = self._find(dev_id)
                if dev is None or not dev.leds:
                    return
                if dev_id not in self._direct:
                    try:
                        dev.set_mode("direct")
                    except Exception:  # noqa: BLE001 - some devices only offer "static"/"custom"
                        try:
                            dev.set_custom_mode()
                        except Exception:  # noqa: BLE001
                            pass
                    self._direct.add(dev_id)
                n = len(dev.leds)
                cols = (list(colors) + [(0, 0, 0)] * n)[:n]
                dev.set_colors([RGBColor(*c) for c in cols], fast=True)
            except Exception as exc:  # noqa: BLE001
                self._fail(exc)
