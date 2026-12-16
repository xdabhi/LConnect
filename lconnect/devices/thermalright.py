"""Thermalright digital LED devices (USB 0416:8001), driven the way TRCC does.

Thermalright's Windows app (TRCC) drives its "Digital" coolers, the MC-3
Digital RAM cooler among them, over HID with 64-byte reports. The wire format
here follows the protocol notes of the open-source TRCC Linux port
(github.com/Lexonight1/thermalright-trcc-linux, doc/PROTOCOL_USBLED.md); the
code is LConnect's own.

Wire format::

    handshake  64 bytes: DA DB DC DD, 8 x 00, 01, zero padding
               reply: [4] = SUB, [5] = PM (product model)
    frame      20-byte header: DA DB DC DD, 8 x 00, 02, 00 00 00,
               payload length (uint16 LE), 00 00
               then one R,G,B triple per LED (each channel x 0.4),
               sent as 64-byte reports, the last one zero-padded

The firmware answers the handshake only once per power cycle, so a good reply
is cached on disk and reused. Frames need about 30 ms between them.

The MC-3 Digital (PM 128) has 31 LEDs: three indicators (the degree dot, "MT"
and "G") and four 7-segment digits. The LEDs are addressed here in a logical
order (indicators first, then each digit's segments a-g) and reordered to the
firmware's wire order just before sending.
"""

from __future__ import annotations

import json
import logging
import math
import os
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from ..usbio import UsbBulk, UsbError

log = logging.getLogger(__name__)

RGB = tuple[int, int, int]

MAGIC = bytes((0xDA, 0xDB, 0xDC, 0xDD))
CMD_INIT = 1
CMD_DATA = 2
REPORT_SIZE = 64
HEADER_SIZE = 20
WIRE_SCALE = 0.4  # TRCC scales every channel by 0.4 before sending
FRAME_GAP_S = 0.030
EP_OUT = 0x02
EP_IN = 0x81

# ---------------------------------------------------------------------------
# MC-3 Digital layout (TRCC calls this panel style "LC1", PM byte 128)

MC3_PM = 128
MC3_LED_COUNT = 31
IND_DEGREE, IND_MT, IND_G = 0, 1, 2
# Each digit's LEDs in segment order a, b, c, d, e, f, g.
MC3_DIGITS: tuple[tuple[int, ...], ...] = tuple(tuple(range(3 + 7 * d, 10 + 7 * d)) for d in range(4))
# Physical (wire) LED i shows logical LED MC3_WIRE_ORDER[i].
MC3_WIRE_ORDER: tuple[int, ...] = (
    2, 1, 26, 27, 28, 30, 25, 24, 0,
    29, 19, 20, 21, 23, 18, 17, 22,
    12, 13, 14, 16, 11, 10, 15,
    5, 6, 7, 9, 4, 3, 8,
)
# Colour groups: one colour per digit (as TRCC does), indicators share one.
MC3_GROUPS: tuple[tuple[int, ...], ...] = (*MC3_DIGITS, (IND_DEGREE, IND_MT, IND_G))


@dataclass(frozen=True)
class Model:
    key: str
    name: str
    led_count: int


MODELS_BY_PM = {MC3_PM: Model("mc3", "MC-3 Digital", MC3_LED_COUNT)}
MODELS_BY_KEY = {m.key: m for m in MODELS_BY_PM.values()}

# ---------------------------------------------------------------------------
# 7-segment glyphs: segments a (top), b (top right), c (bottom right),
# d (bottom), e (bottom left), f (top left), g (middle)

GLYPHS = {
    "0": "abcdef", "1": "bc", "2": "abdeg", "3": "abcdg", "4": "bcfg",
    "5": "acdfg", "6": "acdefg", "7": "abc", "8": "abcdefg", "9": "abcdfg",
    "C": "adef", "F": "aefg", "-": "g", " ": "",
}
SEGMENT_ORDER = "abcdefg"

DISPLAY_SOURCES = ("temp", "speed", "used")
MODES = {
    "sync": "Follow LConnect lighting",
    "static": "Monochrome",
    "breathing": "Monochrome breathe",
    "color_cycle": "Color cycle",
    "rainbow": "Rainbow",
    "temperature": "According to temperature",
    "load": "According to load",
    "off": "Off",
}
# TRCC's colour swatches
PRESET_COLORS = ["#ff002a", "#ff6e00", "#ffff00", "#00ff00", "#00ffff", "#005bff", "#d600ff", "#ffffff"]
# TRCC's "according to temperature / load" scale: below 30, 50, 70, 90, and above
LINKED_SCALE: tuple[tuple[float, RGB], ...] = (
    (30, (0, 255, 255)), (50, (0, 255, 0)), (70, (255, 255, 0)), (90, (255, 110, 0)), (math.inf, (255, 0, 0)),
)

DEFAULT_SPEC = {
    "mode": "sync",          # see MODES
    "color": "#ffffff",      # monochrome / breathe colour
    "brightness": 100,
    "display": "temp",       # temp | speed | used
    "circulate": False,      # rotate through temp, speed and used
    "interval": 2,           # seconds per value when circulating
    "unit": "C",             # C | F
    "model": "auto",         # "auto" or a model key (mc3) when the handshake can't tell
}


def spec_for(cfg: dict, dev_id: str) -> dict:
    tr = cfg.get("thermalright", {}) or {}
    return {**DEFAULT_SPEC, **(tr.get("*") or {}), **(tr.get(dev_id) or {})}


# ---------------------------------------------------------------------------
# packets

def init_packet() -> bytes:
    pkt = bytearray(REPORT_SIZE)
    pkt[0:4] = MAGIC
    pkt[12] = CMD_INIT
    return bytes(pkt)


def parse_handshake(reply: bytes | None) -> tuple[int, int] | None:
    """(pm, sub) from a handshake reply, or None when it isn't one."""
    if not reply or len(reply) < 13 or bytes(reply[0:4]) != MAGIC or reply[12] != CMD_INIT:
        return None
    return reply[5], reply[4]


def to_wire_order(colors: list[RGB], order: tuple[int, ...] = MC3_WIRE_ORDER) -> list[RGB]:
    if len(colors) != len(order):
        return list(colors)
    return [colors[i] for i in order]


def frame_packet(colors: list[RGB]) -> bytes:
    """Header plus payload for colours already in wire order."""
    payload = bytearray(len(colors) * 3)
    for i, (r, g, b) in enumerate(colors):
        payload[3 * i : 3 * i + 3] = bytes(max(0, min(255, int(c * WIRE_SCALE))) for c in (r, g, b))
    head = bytearray(HEADER_SIZE)
    head[0:4] = MAGIC
    head[12] = CMD_DATA
    head[16:18] = len(payload).to_bytes(2, "little")
    return bytes(head) + bytes(payload)


def reports(packet: bytes) -> list[bytes]:
    out = []
    for i in range(0, len(packet), REPORT_SIZE):
        chunk = packet[i : i + REPORT_SIZE]
        out.append(chunk + bytes(REPORT_SIZE - len(chunk)))
    return out


# ---------------------------------------------------------------------------
# what the digits show

def _put(text: str, mask: list[bool]) -> None:
    """Write up to four characters, right-aligned, onto the digits."""
    text = text[-4:].rjust(4)
    for digit, ch in zip(MC3_DIGITS, text):
        for seg in GLYPHS.get(ch, ""):
            mask[digit[SEGMENT_ORDER.index(seg)]] = True


def display_source(spec: dict, t: float) -> str:
    if spec.get("circulate"):
        interval = max(1.0, float(spec.get("interval") or 2))
        return DISPLAY_SOURCES[int(t // interval) % len(DISPLAY_SOURCES)]
    src = spec.get("display", "temp")
    return src if src in DISPLAY_SOURCES else "temp"


def display_mask(source: str, values: dict, unit: str = "C") -> list[bool]:
    """Which of the MC-3's 31 LEDs are lit for one reading.

    temp: three digits plus C or F and the degree dot; speed: MT/s with "MT";
    used: GB in use with "G". A missing reading shows dashes.
    """
    mask = [False] * MC3_LED_COUNT
    if source == "temp":
        v = values.get("mem_temp")
        unit = "F" if str(unit).upper() == "F" else "C"
        if v is None:
            digits = " --"
        else:
            if unit == "F":
                v = v * 9 / 5 + 32
            digits = str(max(0, min(999, int(v)))).rjust(3)
        _put(digits + unit, mask)
        mask[IND_DEGREE] = True
    elif source == "speed":
        v = values.get("mem_speed")
        _put("--" if not v else str(max(0, min(9999, int(round(v))))), mask)
        mask[IND_MT] = True
    else:
        v = values.get("mem_used_gb")
        _put("--" if v is None else str(max(0, min(9999, int(v)))), mask)
        mask[IND_G] = True
    return mask


# ---------------------------------------------------------------------------
# colours

def _hex(text: str) -> RGB:
    t = str(text).strip().lstrip("#")
    if len(t) == 3:
        t = "".join(c * 2 for c in t)
    try:
        return (int(t[0:2], 16), int(t[2:4], 16), int(t[4:6], 16))
    except ValueError:
        return (255, 255, 255)


def _wheel(pos: float) -> RGB:
    """TRCC's colour wheel: red, yellow, green, cyan, blue, magenta, at full brightness."""
    p = (pos % 1.0) * 6
    i = int(p)
    f = p - i
    up, down = int(255 * f), int(255 * (1 - f))
    return [(255, up, 0), (down, 255, 0), (0, 255, up), (0, down, 255), (up, 0, 255), (255, 0, down)][i % 6]


def linked_color(value: float | None) -> RGB | None:
    if value is None:
        return None
    for limit, color in LINKED_SCALE:
        if value < limit:
            return color
    return LINKED_SCALE[-1][1]


class ColorRenderer:
    """Per-group colours for one tick. Holds the last linked colour so a sensor
    that drops out for a moment doesn't change the colour."""

    TICK_S = 0.030  # TRCC's effect timer

    def __init__(self) -> None:
        self.last_linked: RGB = LINKED_SCALE[0][1]

    def group_colors(self, spec: dict, t: float, values: dict, groups: int, sync_frame=None) -> list[RGB]:
        mode = spec.get("mode", "sync")
        tick = int(t / self.TICK_S)
        base = _hex(spec.get("color", "#ffffff"))
        if mode == "off":
            return [(0, 0, 0)] * groups
        if mode == "static":
            out = [base] * groups
        elif mode == "breathing":
            k = tick % 66  # about 2 s: 33 ticks up, 33 down, never fully dark
            level = k / 33 if k < 33 else (66 - k) / 33
            f = 0.2 + 0.8 * level
            out = [tuple(int(c * f) for c in base)] * groups
        elif mode == "color_cycle":
            out = [_wheel(tick / 168)] * groups  # 6 phases x 28 ticks, about 5 s
        elif mode == "rainbow":
            out = [_wheel((tick * 4 + g * 768 / (groups * 6)) / 768) for g in range(groups)]
        elif mode in ("temperature", "load"):
            v = values.get("mem_temp" if mode == "temperature" else "ram_used")
            c = linked_color(v)
            if c is not None:
                self.last_linked = c
            out = [self.last_linked] * groups
        elif mode == "sync" and sync_frame is not None:
            out = list(sync_frame)[:groups] or [base]
            out += [out[-1]] * (groups - len(out))
            return out  # the LConnect effect already applied its brightness
        else:
            out = [base] * groups
        bright = max(0, min(100, int(spec.get("brightness", 100)))) / 100
        if bright < 1.0:
            out = [tuple(int(c * bright) for c in col) for col in out]
        return out


def compose(mask: list[bool], group_colors: list[RGB], groups=MC3_GROUPS) -> list[RGB]:
    """Logical-order LED colours: each lit LED takes its group's colour."""
    out: list[RGB] = [(0, 0, 0)] * len(mask)
    for color, leds in zip(group_colors, groups):
        for i in leds:
            if mask[i]:
                out[i] = color
    return out


# ---------------------------------------------------------------------------
# handshake cache

def state_dir() -> Path:
    env = os.environ.get("LCONNECT_STATE_DIR")
    if env:
        return Path(env)
    base = os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local", "state")
    return Path(base) / "lconnect"


def _cache_path() -> Path:
    return state_dir() / "thermalright.json"


def load_cached(key: str) -> dict | None:
    try:
        with open(_cache_path(), encoding="utf-8") as fh:
            return json.load(fh).get(key)
    except (OSError, ValueError):
        return None


def save_cached(key: str, pm: int, sub: int) -> None:
    path = _cache_path()
    try:
        try:
            with open(path, encoding="utf-8") as fh:
                data = json.load(fh)
        except (OSError, ValueError):
            data = {}
        data[key] = {"pm": pm, "sub": sub}
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".tmp")
        tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        os.replace(tmp, path)
    except OSError as exc:
        log.debug("cannot cache Thermalright handshake: %s", exc)


# ---------------------------------------------------------------------------
# device

class ThermalrightLed:
    """One Thermalright LED controller. ``identify`` once, then ``show`` frames."""

    def __init__(self, dev, usb: UsbBulk | None = None) -> None:
        self.usb = usb or UsbBulk(dev, "Thermalright LED", ep_out=EP_OUT, ep_in=EP_IN)
        self.pm: int | None = None
        self.sub: int | None = None
        self.source = "none"  # live | cached | assumed | config
        self.model: Model | None = None
        self._last_frame_at = 0.0
        self._last_sent: bytes | None = None
        self._last_sent_at = 0.0
        self._send_lock = threading.Lock()

    @property
    def id(self) -> str:
        return self.usb.location.key

    @property
    def name(self) -> str:
        if self.model:
            return f"Thermalright {self.model.name}"
        return f"Thermalright LED (PM {self.pm})" if self.pm is not None else "Thermalright LED"

    def close(self) -> None:
        self.usb.close()

    def handshake(self, attempts: int = 2) -> tuple[int, int] | None:
        for _ in range(attempts):
            with self.usb.lock:
                self.usb.flush()
                time.sleep(0.05)
                self.usb.write(init_packet())
                time.sleep(0.2)
                got = parse_handshake(self.usb.read(REPORT_SIZE, 500))
            if got:
                return got
        return None

    def identify(self, forced_model: str = "auto") -> Model | None:
        """Work out the model: live handshake, else the cached one, else assume an MC-3."""
        got = None
        try:
            got = self.handshake()
        except UsbError as exc:
            log.debug("%s: handshake failed: %s", self.id, exc)
        if got:
            self.pm, self.sub = got
            self.source = "live"
            save_cached(self.id, *got)
        else:
            cached = load_cached(self.id)
            if cached:
                self.pm, self.sub = int(cached["pm"]), int(cached.get("sub", 0))
                self.source = "cached"
        if forced_model in MODELS_BY_KEY:
            self.model = MODELS_BY_KEY[forced_model]
            self.source = "config" if self.pm is None else self.source
        elif self.pm is not None:
            self.model = MODELS_BY_PM.get(self.pm)
        else:
            # The firmware answers only once per power cycle; when another
            # program (or a previous boot) already asked, assume the one model
            # LConnect knows.
            self.model = MODELS_BY_PM[MC3_PM]
            self.source = "assumed"
        log.info("%s: %s (pm=%s sub=%s, %s)", self.id, self.name, self.pm, self.sub, self.source)
        return self.model

    def show(self, logical: list[RGB], keepalive_s: float = 2.0) -> bool:
        """Send one frame (logical LED order). Unchanged frames are only resent
        every ``keepalive_s`` seconds. Returns True if a frame went out."""
        packet = frame_packet(to_wire_order(logical))
        now = time.monotonic()
        if packet == self._last_sent and now - self._last_sent_at < keepalive_s:
            return False
        with self._send_lock:
            wait = FRAME_GAP_S - (now - self._last_frame_at)
            if wait > 0:
                time.sleep(wait)
            try:
                self._write(packet)
            except UsbError:
                self.usb.reopen()
                self._write(packet)
            self._last_frame_at = time.monotonic()
            self._last_sent, self._last_sent_at = packet, self._last_frame_at
        return True

    def _write(self, packet: bytes) -> None:
        with self.usb.lock:
            for rep in reports(packet):
                self.usb.write(rep, 200)
