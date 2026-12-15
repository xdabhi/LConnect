"""USB LCD panels of the "lcd207" family: HydroShift II LCD (Circle/Square)
and the 8.8" Universal Screen.

Frames are pushed as JPEG behind an encrypted 512-byte header (see
``proto.crypto``). The HydroShift II pump head shares the same USB pipe for
pump/fan control (0xFB), telemetry (0xFA) and its RGB ring (0xFC).

Hard-won rules carried over from the reference implementation:
* Always read the reply and drain leftovers after each command, or the
  panel eventually stops accepting writes.
* Never send a control command while the panel's frame buffer is full;
  wait for the buffer level reported in the frame ack to drop.
* SyncPumpFan must not be spammed: at most every ~3.6 s unless the target
  changes noticeably.
"""

from __future__ import annotations

import io
import logging
import threading
import time
from dataclasses import dataclass

from PIL import Image

from ..ids import ScreenModel
from ..proto import crypto, tinyuz
from ..usbio import UsbBulk, UsbError

log = logging.getLogger(__name__)

H2_RING_LEDS = 24


@dataclass
class H2Telemetry:
    coolant_temp: int
    pump_rpm: int
    fan_rpm: list[int]
    at: float


def parse_h2_params(reply: bytes | None) -> H2Telemetry | None:
    if not reply or len(reply) < 32 or reply[0] != crypto.CMD_GET_H2_PARAMS:
        return None
    return H2Telemetry(
        coolant_temp=reply[13],
        pump_rpm=int.from_bytes(reply[20:22], "big"),
        fan_rpm=[int.from_bytes(reply[14 + 2 * i : 16 + 2 * i], "big") for i in range(3)],
        at=time.monotonic(),
    )


def _valid_fw(reply: bytes | None) -> str | None:
    if not reply or reply[0] != crypto.CMD_GET_VER or len(reply) < 40:
        return None
    text = reply[8:40].split(b"\x00", 1)[0]
    if text and all(32 <= b < 127 for b in text):
        return text.decode()
    return None


def h2_pump_pwm(duty_pct: float, square: bool) -> int:
    """Map 0-100 % to the pump's PWM timer via its RPM table."""
    lo, hi = 1600, 3200 if square else 2500
    rpm = lo + max(0.0, min(100.0, duty_pct)) / 100 * (hi - lo)
    from .wireless import pump_rpm_to_timer

    return pump_rpm_to_timer(round(rpm), "h2s" if square else "h2c")


class LcdPanel:
    def __init__(self, dev, model: ScreenModel) -> None:
        self.model = model
        self.usb = UsbBulk(dev, model.name)
        self.builder = crypto.PacketBuilder()
        self.firmware: str | None = None
        self.initialized = False
        self.lock = self.usb.lock
        self._failures = 0

    @property
    def id(self) -> str:
        return self.usb.location.key

    @property
    def is_aio(self) -> bool:
        return self.model.is_aio

    def close(self) -> None:
        self.usb.close()

    # -- low level -----------------------------------------------------
    def _cmd(self, header: bytes, reply_timeout_ms: int = 2000) -> bytes | None:
        return self.usb.exchange(header, 2000, reply_timeout_ms)

    def _query_level(self) -> int | None:
        reply = self._cmd(self.builder.query_block(), 500)
        if not reply or reply[0] in (crypto.CMD_GET_H2_PARAMS, crypto.CMD_SYNC_PUMP_FAN, crypto.CMD_PUSH_RGB_DATA):
            return None
        return reply[8] if len(reply) > 8 else None

    def wait_buffer(self, threshold: int = 2, timeout: float = 5.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            level = self._query_level()
            if level is None or level <= threshold:
                return
            time.sleep(0.05)

    # -- lifecycle -----------------------------------------------------
    def initialize(self) -> None:
        with self.lock:
            self.usb.flush()
            self._cmd(self.builder.stop_play(), 300)
            if self.is_aio:
                # wake preamble: the H2 ignores control until StopPlay/StopClock/GetVer
                time.sleep(0.15)
                self._cmd(self.builder.stop_clock(), 300)
                time.sleep(0.15)
            self.firmware = _valid_fw(self._cmd(self.builder.get_ver(), 1000)) or self.firmware
            try:
                self._cmd(self.builder.frame_rate(30), 1000)
            except UsbError as exc:  # the H2 sometimes fails this transiently
                log.warning("%s: frame rate: %s", self.model.name, exc)
            self._cmd(self.builder.sync_clock(2), 1000)
            self._cmd(self.builder.stop_clock(), 1000)
            self._clear_layers()
            self.initialized = True
            log.info("%s ready (firmware %s)", self.model.name, self.firmware or "?")

    def _clear_layers(self) -> None:
        w, h = self.model.width, self.model.height
        png = io.BytesIO()
        Image.new("RGBA", (w, h), (0, 0, 0, 0)).save(png, "PNG")
        data = png.getvalue()
        self.usb.exchange(self.builder.png(len(data)) + data)
        jpg = io.BytesIO()
        Image.new("RGB", (w, h), (0, 0, 0)).save(jpg, "JPEG", quality=self.model.jpeg_quality)
        data = jpg.getvalue()
        self.usb.exchange(self.builder.jpeg(len(data)) + data)

    def recover(self) -> None:
        log.warning("%s: recovering USB connection", self.model.name)
        self.initialized = False
        self.usb.reopen()
        self.initialize()

    # -- frames ----------------------------------------------------------
    def encode(self, img: Image.Image) -> bytes:
        """Encode a native-resolution image as JPEG within the panel's payload limit."""
        if img.size != (self.model.width, self.model.height):
            img = img.resize((self.model.width, self.model.height), Image.LANCZOS)
        img = img.convert("RGB")
        quality = self.model.jpeg_quality
        while True:
            buf = io.BytesIO()
            img.save(buf, "JPEG", quality=quality, optimize=False)
            data = buf.getvalue()
            if len(data) + 512 <= self.model.max_payload or quality <= 40:
                return data
            quality -= 10

    def push_jpeg(self, jpeg: bytes) -> None:
        if not self.initialized:
            self.initialize()
        packet = self.builder.jpeg(len(jpeg)) + jpeg
        try:
            with self.lock:
                reply = self.usb.exchange(packet)
                if reply and reply[0] not in (0xFA, 0xFB, 0xFC) and len(reply) > 8 and reply[8] > 3:
                    self.wait_buffer(2)
            self._failures = 0
        except UsbError:
            self._failures += 1
            if self._failures > 3:
                raise
            self.recover()

    def push_image(self, img: Image.Image) -> None:
        self.push_jpeg(self.encode(img))

    def set_brightness(self, value: int) -> None:
        with self.lock:
            self.wait_buffer(2)
            self._cmd(self.builder.brightness(value), 1000)


class HydroShift2(LcdPanel):
    """HydroShift II LCD pump head: LCD + pump + 3 fan headers + 24-LED ring."""

    SYNC_INTERVAL = 3.6

    def __init__(self, dev, model: ScreenModel) -> None:
        super().__init__(dev, model)
        self.square = "Square" in model.name
        self.wireless_mode = False  # True when the AIO is driven over RF instead
        self._last_sync: tuple[float, int, tuple[int, int, int]] | None = None
        self._telemetry: H2Telemetry | None = None
        self._ring_payload: bytes | None = None
        self._tl = threading.Lock()

    def telemetry(self, max_age: float = 1.0) -> H2Telemetry | None:
        t = self._telemetry
        if t and time.monotonic() - t.at < max_age:
            return t
        try:
            with self.lock:
                self.wait_buffer(2, 1.0)
                for _ in range(2):  # a late reply to another command may arrive first
                    parsed = parse_h2_params(self._cmd(self.builder.get_h2_params(), 1000))
                    if parsed:
                        self._telemetry = parsed
                        break
        except UsbError as exc:
            log.debug("H2 telemetry failed: %s", exc)
        return self._telemetry

    def set_cooling(self, pump_pct: float, fan_duties: tuple[int, int, int]) -> bool:
        """Pump 0-100 %, fans 0-255. Returns True if a packet went out."""
        if self.wireless_mode:
            return False
        pump_key = round(pump_pct * 2.55)
        now = time.monotonic()
        if self._last_sync:
            at, pump, fans = self._last_sync

            def changed(a: int, b: int) -> bool:
                return abs(a - b) >= 8 or (b == 255 and a != 255)

            if now - at < self.SYNC_INTERVAL and not changed(pump, pump_key) and not any(
                changed(a, b) for a, b in zip(fans, fan_duties)
            ):
                return False
        header = self.builder.sync_pump_fan(h2_pump_pwm(pump_pct, self.square), *fan_duties)
        with self.lock:
            self.wait_buffer(2, 1.0)
            self.usb.write_full(header)
            self.usb.read(512, 250)
            self.usb.flush()
        self._last_sync = (now, pump_key, tuple(fan_duties))
        return True

    def set_ring(self, frames: list[list[tuple[int, int, int]]], interval_ticks: int = 5) -> None:
        """Upload a looping animation to the 24-LED pump ring (wired mode only)."""
        if self.wireless_mode:
            return
        raw = bytearray()
        for frame in frames:
            for i in range(H2_RING_LEDS):
                raw += bytes(frame[i] if i < len(frame) else (0, 0, 0))
        key = bytes(raw) + bytes([interval_ticks])
        if key == self._ring_payload:
            return
        payload = tinyuz.compress(bytes(raw)) + len(frames).to_bytes(2, "big") + bytes([max(1, min(255, interval_ticks)), H2_RING_LEDS])
        packet = self.builder.push_rgb_data(len(payload)) + payload
        with self.lock:
            self.wait_buffer(2, 2.0)
            for header in (self.builder.stop_play(), self.builder.stop_clock()):
                self.usb.write_full(header)
                self.usb.read(512, 300)
            self.usb.write_full(packet)
            self.usb.read(512, 100)
            # The panel goes silent after a ring upload until the handle is reopened.
            deadline = time.monotonic() + 10
            self.usb.reopen()
            self.usb.flush()
            while time.monotonic() < deadline:
                self.usb.write_full(self.builder.get_ver())
                if _valid_fw(self.usb.read(512, 500)):
                    break
                time.sleep(0.25)
            self.initialized = False
        self._ring_payload = key
        self.initialize()
