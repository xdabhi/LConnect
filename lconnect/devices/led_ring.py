"""ARGB frame of the 8.8" Universal Screen (USB 0416:8050).

Streamed per-LED: 64-byte packets ``[0x11, led_offset, 0, 0] + 20 x RGB``.
The ring holds the last frame, so effects are animated from the host.
"""

from __future__ import annotations

from ..ids import US88_LED_COUNT
from ..usbio import UsbBulk, UsbError

CMD_SET_LEDS = 0x11
LEDS_PER_PACKET = 20


class LedRing:
    def __init__(self, dev, name: str = "Universal Screen 8.8\" ARGB", led_count: int = US88_LED_COUNT) -> None:
        self.usb = UsbBulk(dev, name)
        self.name = name
        self.led_count = led_count

    @property
    def id(self) -> str:
        return self.usb.location.key

    def close(self) -> None:
        self.usb.close()

    def show(self, colors: list[tuple[int, int, int]]) -> None:
        n = self.led_count
        colors = list(colors[:n]) + [(0, 0, 0)] * max(0, n - len(colors))
        try:
            self._send(colors)
        except UsbError:
            self.usb.reopen()
            self._send(colors)

    def _send(self, colors: list[tuple[int, int, int]]) -> None:
        with self.usb.lock:
            for start in range(0, self.led_count, LEDS_PER_PACKET):
                pkt = bytearray(64)
                pkt[0] = CMD_SET_LEDS
                pkt[1] = start
                for i, (r, g, b) in enumerate(colors[start : start + LEDS_PER_PACKET]):
                    pkt[4 + 3 * i : 7 + 3 * i] = bytes((r & 0xFF, g & 0xFF, b & 0xFF))
                self.usb.write(bytes(pkt))
