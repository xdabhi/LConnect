"""Small pyusb wrapper shared by all drivers.

All Lian Li devices used here talk over interface 0 with OUT endpoint 0x01
and IN endpoint 0x81 (bulk on the LCD panels, interrupt on some dongles;
pyusb picks the right transfer type from the descriptor). Other devices pass
their own endpoints (the Thermalright LED controllers write to 0x02).
"""

from __future__ import annotations

import logging
import threading
import time
from dataclasses import dataclass

import usb.core
import usb.util

log = logging.getLogger(__name__)

EP_OUT = 0x01
EP_IN = 0x81
DEFAULT_TIMEOUT_MS = 1000


class UsbError(RuntimeError):
    pass


@dataclass(frozen=True)
class UsbLocation:
    vid: int
    pid: int
    bus: int
    address: int
    port_path: tuple[int, ...]
    serial: str | None

    @property
    def key(self) -> str:
        if self.serial:
            return f"{self.vid:04x}:{self.pid:04x}:{self.serial}"
        ports = ".".join(str(p) for p in self.port_path) or str(self.address)
        return f"{self.vid:04x}:{self.pid:04x}@{self.bus}-{ports}"


def _sysfs_serial(dev: usb.core.Device) -> str | None:
    """Read the serial the kernel cached; avoids EP0 stalls on some panels."""
    try:
        ports = ".".join(str(p) for p in (dev.port_numbers or ()))
        if not ports:
            return None
        with open(f"/sys/bus/usb/devices/{dev.bus}-{ports}/serial", encoding="ascii", errors="ignore") as fh:
            return fh.read().strip() or None
    except OSError:
        return None


def locate(dev: usb.core.Device) -> UsbLocation:
    return UsbLocation(
        vid=dev.idVendor,
        pid=dev.idProduct,
        bus=dev.bus,
        address=dev.address,
        port_path=tuple(dev.port_numbers or ()),
        serial=_sysfs_serial(dev),
    )


def find_all(ids: list[tuple[int, int]]) -> list[usb.core.Device]:
    found = []
    for vid, pid in ids:
        found.extend(usb.core.find(find_all=True, idVendor=vid, idProduct=pid) or [])
    return found


class UsbBulk:
    """One claimed interface with a lock around every transaction."""

    def __init__(self, dev: usb.core.Device, name: str, interface: int = 0,
                 ep_out: int = EP_OUT, ep_in: int = EP_IN) -> None:
        self.dev = dev
        self.name = name
        self.interface = interface
        self.ep_out = ep_out
        self.ep_in = ep_in
        self.location = locate(dev)
        self.lock = threading.RLock()
        self._claimed = False
        self._open()

    def _open(self) -> None:
        dev = self.dev
        try:
            if dev.is_kernel_driver_active(self.interface):
                dev.detach_kernel_driver(self.interface)
                log.debug("%s: detached kernel driver", self.name)
        except (NotImplementedError, usb.core.USBError):
            pass
        try:
            cfg = dev.get_active_configuration()
        except usb.core.USBError:
            cfg = None
        if cfg is None:
            try:
                dev.set_configuration()
            except usb.core.USBError as exc:  # pragma: no cover - hardware path
                log.debug("%s: set_configuration failed: %s", self.name, exc)
        # Deliberately no SET_INTERFACE: the wireless dongles drop the next OUT packet after it.
        try:
            usb.util.claim_interface(dev, self.interface)
        except usb.core.USBError as exc:
            raise UsbError(f"{self.name}: cannot claim interface ({exc}). Is another program (L-Connect, OpenRGB, another lconnect) using it?") from exc
        self._claimed = True
        log.info("%s opened at bus %s addr %s", self.name, self.location.bus, self.location.address)

    def close(self) -> None:
        with self.lock:
            if self._claimed:
                try:
                    usb.util.release_interface(self.dev, self.interface)
                except usb.core.USBError:
                    pass
                self._claimed = False
            usb.util.dispose_resources(self.dev)

    def reopen(self) -> None:
        """Re-find the device at the same port and claim it again."""
        with self.lock:
            self.close()
            loc = self.location
            for dev in usb.core.find(find_all=True, idVendor=loc.vid, idProduct=loc.pid) or []:
                if dev.bus == loc.bus and tuple(dev.port_numbers or ()) == loc.port_path:
                    self.dev = dev
                    self._open()
                    for ep in (self.ep_out, self.ep_in):
                        try:
                            self.dev.clear_halt(ep)
                        except usb.core.USBError:
                            pass
                    return
            raise UsbError(f"{self.name}: device disappeared")

    # -- transfers -------------------------------------------------------
    def write(self, data: bytes, timeout_ms: int = DEFAULT_TIMEOUT_MS) -> int:
        try:
            return self.dev.write(self.ep_out, data, timeout=timeout_ms)
        except usb.core.USBError as exc:
            raise UsbError(f"{self.name}: write failed: {exc}") from exc

    def write_full(self, data: bytes, timeout_ms: int = 2000) -> None:
        view = memoryview(data)
        sent = 0
        while sent < len(view):
            n = self.write(view[sent:], timeout_ms)
            if n <= 0:
                raise UsbError(f"{self.name}: short write")
            sent += n

    def read(self, size: int = 512, timeout_ms: int = DEFAULT_TIMEOUT_MS) -> bytes | None:
        try:
            return bytes(self.dev.read(self.ep_in, size, timeout=timeout_ms))
        except usb.core.USBTimeoutError:
            return None
        except usb.core.USBError as exc:
            if getattr(exc, "errno", None) == 110:  # ETIMEDOUT on some backends
                return None
            raise UsbError(f"{self.name}: read failed: {exc}") from exc

    def flush(self) -> None:
        """Drain stale replies so the next read belongs to the next command."""
        for _ in range(64):
            if not self.read(64, 5):
                return

    def read_until_silence(self, max_bytes: int, first_timeout_ms: int = 100, chunk_timeout_ms: int = 10) -> bytes:
        buf = bytearray()
        timeout = first_timeout_ms
        while len(buf) < max_bytes:
            # 64-byte reads: on interrupt endpoints a larger buffer waits for more
            # packets and libusb drops the partial data on timeout.
            chunk = self.read(64, timeout)
            if not chunk:
                break
            buf += chunk
            timeout = chunk_timeout_ms
        return bytes(buf[:max_bytes])

    def exchange(self, packet: bytes, timeout_ms: int = 2000, reply_timeout_ms: int = 2000) -> bytes | None:
        """Write one command, read its reply and flush leftovers, all under the lock."""
        with self.lock:
            self.write_full(packet, timeout_ms)
            reply = self.read(512, reply_timeout_ms)
            self.flush()
            return reply


def sleep_ms(ms: float) -> None:
    time.sleep(ms / 1000.0)
