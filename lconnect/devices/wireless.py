"""Lian Li wireless (L-Wireless) controller: TX + RX dongles and the fan groups
and AIOs bound to them.

Protocol summary (reverse engineered by the sgtaziz/lian-li-linux project):

* TX dongle sends RF frames. A 240-byte RF frame goes out as four 64-byte
  USB packets ``[0x10, chunk_idx, channel, rx_slot] + 60 bytes``.
* RX dongle answers ``GetDev`` (``[0x10, pages]``) with
  ``[0x10, count, pwm_lo, pwm_hi] + count * 42-byte device records``.
* TX answers ``GetMac`` (``[0x11, channel]``) with ``[0x11, mac(6), clock(4)...]``,
  which gives the master MAC and confirms the RF channel.

Every RF frame starts ``[0x12, opcode, target_mac(6), master_mac(6), rx, channel, ...]``.

Fans must already be bound to this dongle pair (done once in L-Connect 3,
which can run in a Windows VM with the dongles passed through).
"""

from __future__ import annotations

import logging
import threading
import time
from dataclasses import dataclass, field

from .. import ids
from ..proto import tinyuz
from ..usbio import UsbBulk, UsbError, find_all

log = logging.getLogger(__name__)

USB_CMD_SEND_RF = 0x10
USB_CMD_GET_MAC = 0x11

RF_SELECT = 0x12
RF_PWM = 0x10
RF_SET_RGB = 0x20
RF_AIO_PARAMS = 0x21
RF_MB_LIGHT_SYNC = 0x27

RF_DATA_SIZE = 240
RF_CHUNK = 60
RGB_CHUNK_BYTES = 220
MAX_RGB_COMPRESSED = 12_288
RECORD_SIZE = 42
AIO_PARAM_LEN = 32

GAP_BETWEEN_FRAMES = 0.005
GAP_AFTER_RGB = 0.010


# ---------------------------------------------------------------------------
# Device model
# ---------------------------------------------------------------------------
@dataclass(frozen=True)
class FanKind:
    key: str
    name: str
    leds_per_fan: int
    min_duty_pct: int
    is_aio: bool = False
    pump_rpm: tuple[int, int] | None = None
    fixed_leds: int | None = None  # RGB-only devices
    cl_filter: bool = False
    mb_sync: bool = True


KINDS = {
    "slv3": FanKind("slv3", "UNI FAN SL V3 Wireless", 40, 14),
    "slv3lcd": FanKind("slv3lcd", "UNI FAN SL V3 Wireless LCD", 40, 14),
    "tlv2": FanKind("tlv2", "UNI FAN TL Wireless", 26, 11),
    "tlv2lcd": FanKind("tlv2lcd", "UNI FAN TL Wireless LCD", 26, 10),
    "slinf": FanKind("slinf", "UNI FAN SL-INF Wireless", 44, 11),
    "cl": FanKind("cl", "UNI FAN CL Wireless", 24, 10, cl_filter=True),
    "clv2": FanKind("clv2", "UNI FAN CL V2 Wireless", 24, 10, cl_filter=True),
    "slinfv3": FanKind("slinfv3", "UNI FAN SL-INF V3 Wireless", 44, 10),
    "tlv3": FanKind("tlv3", "UNI FAN TL V3 Wireless", 26, 11),
    "slv4": FanKind("slv4", "UNI FAN SL V4 Wireless", 52, 14),
    "p28v2": FanKind("p28v2", "UNI FAN P28 V2 Wireless", 9, 8),
    "h2c": FanKind("h2c", "HydroShift II LCD-C (wireless)", 24, 10, is_aio=True, pump_rpm=(1600, 2500)),
    "h2s": FanKind("h2s", "HydroShift II LCD-S (wireless)", 24, 10, is_aio=True, pump_rpm=(1600, 3200)),
    "strimer": FanKind("strimer", "Strimer Plus Wireless", 0, 0, fixed_leds=0, mb_sync=False),
    "us88": FanKind("us88", "Universal Screen 8.8\" (wireless RGB)", 0, 0, fixed_leds=88, mb_sync=False),
    "unknown": FanKind("unknown", "Wireless device", 20, 10, mb_sync=False),
}

STRIMER_LEDS = {1: 116, 2: 132, 3: 174, 4: 88}


def kind_from_fan_byte(b: int) -> str:
    if 20 <= b <= 22:
        return "slv3"
    if 23 <= b <= 26:
        return "slv3lcd"
    if b == 27 or 32 <= b <= 35:
        return "tlv2lcd"
    if 28 <= b <= 31:
        return "tlv2"
    if 36 <= b <= 39:
        return "slinf"
    if 40 <= b <= 42:
        return "cl"
    if 43 <= b <= 50:
        return "slinfv3"
    if 51 <= b <= 58:
        return "tlv3"
    if 59 <= b <= 62:
        return "slv4"
    if b == 63:
        return "p28v2"
    if b in (126, 127):
        return "clv2"
    return "unknown"


def mac_str(mac: bytes) -> str:
    return ":".join(f"{b:02x}" for b in mac)


def parse_mac(text: str) -> bytes:
    return bytes(int(p, 16) for p in text.split(":"))


@dataclass
class WirelessDevice:
    mac: bytes
    master_mac: bytes
    channel: int
    rx_type: int
    device_type: int
    fan_count: int
    right_attach: bool
    fan_types: bytes
    fan_rpms: list[int]
    current_pwm: list[int]
    cmd_seq: int
    kind: str
    effect_index: bytes
    mb_sync: bool
    coolant_temp: int | None
    last_seen: float = field(default_factory=time.monotonic)
    reported_fans: int = -1  # fan count in the record, before any assumption or override

    @property
    def id(self) -> str:
        return mac_str(self.mac)

    @property
    def info(self) -> FanKind:
        return KINDS[self.kind]

    @property
    def is_aio(self) -> bool:
        return self.info.is_aio

    @property
    def pump_rpm(self) -> int | None:
        return self.fan_rpms[3] if self.is_aio else None

    def zone_led_counts(self) -> list[int]:
        """LED counts per zone, in upload order (pump ring first on AIOs)."""
        info = self.info
        if self.kind == "strimer":
            return [STRIMER_LEDS.get(self.device_type, 0)]
        if info.fixed_leds is not None:
            return [info.fixed_leds]
        zones = [24] if info.is_aio else []
        zones += [info.leds_per_fan] * self.fan_count
        return zones

    @property
    def led_count(self) -> int:
        return sum(self.zone_led_counts())

    @property
    def rpm_sync_suspected(self) -> bool:
        """An AIO that reports no fans has L-Connect's "MB RPM Sync" on: its fans then follow the
        motherboard header and ignore wireless speed commands (seen on a HydroShift II LCD-S 360 CL;
        after turning the sync off in L-Connect 3 it reported its 3 fans and took speed commands).
        No command to turn it off is known yet, so this is only reported."""
        return self.is_aio and self.reported_fans == 0

    def to_dict(self) -> dict:
        return {
            "id": self.id,
            "kind": self.kind,
            "name": self.info.name,
            "master": mac_str(self.master_mac),
            "channel": self.channel,
            "rx": self.rx_type,
            "fan_count": self.fan_count,
            "fan_rpm": self.fan_rpms[: self.fan_count],
            "pump_rpm": self.pump_rpm,
            "pwm": self.current_pwm,
            "coolant_temp": self.coolant_temp,
            "mb_sync": self.mb_sync,
            "rpm_sync": self.rpm_sync_suspected,
            "zones": self.zone_led_counts(),
            "is_aio": self.is_aio,
        }


# A wireless HydroShift II reports 0 fans while L-Connect's "MB RPM Sync" is on: its
# fans then follow the motherboard header, but their lights still come through the AIO.
# Assume three (the 360 bundles) so the fan LEDs still get colours; set a count under
# "wireless_fans" in the config for other setups. Once the sync is off the AIO reports
# its real count and this isn't used.
AIO_ASSUMED_FANS = 3


def parse_record(rec: bytes) -> WirelessDevice | None:
    if len(rec) < RECORD_SIZE or rec[41] != 0x1C:
        return None
    device_type = rec[18]
    if device_type == 0xFF:  # another master dongle
        return None
    mac = bytes(rec[0:6])
    if mac == b"\x00" * 6:
        return None
    raw_count = rec[19]
    right = raw_count >= 10
    fan_count = min(4, raw_count - 10 if right else raw_count)
    fan_types = bytes(rec[24:28])
    if device_type == 10:
        kind = "h2c"
    elif device_type == 11:
        kind = "h2s"
    elif 1 <= device_type <= 9:
        kind = "strimer"
    elif device_type == 88:
        kind = "us88"
    else:
        first = next((b for b in fan_types if b), 0)
        kind = kind_from_fan_byte(first) if first else "unknown"
    rpms = [((rec[28 + 2 * i] & 0x0F) << 8) | rec[29 + 2 * i] for i in range(4)]
    is_aio = KINDS[kind].is_aio
    reported = fan_count
    if is_aio and fan_count == 0:
        fan_count = AIO_ASSUMED_FANS
    return WirelessDevice(
        mac=mac,
        master_mac=bytes(rec[6:12]),
        channel=rec[12],
        rx_type=rec[13],
        device_type=device_type,
        fan_count=fan_count,
        right_attach=right,
        fan_types=fan_types,
        fan_rpms=rpms,
        current_pwm=list(rec[36:40]),
        cmd_seq=rec[40],
        kind=kind,
        effect_index=bytes(rec[20:24]),
        mb_sync=bool(rec[28] & 0x40),
        coolant_temp=(rec[27] or None) if is_aio else None,
        reported_fans=reported,
    )


def apply_pwm_constraints(dev: WirelessDevice, pwm: list[int]) -> list[int]:
    out = [max(0, min(255, int(v))) for v in pwm[:4]] + [0] * (4 - len(pwm[:4]))
    info = dev.info
    min_pwm = int(info.min_duty_pct / 100 * 255)
    for i in range(4):
        pump_slot = i == 3 and info.is_aio
        if i >= dev.fan_count and not pump_slot:
            out[i] = 0
            continue
        if 0 < out[i] < min_pwm:
            out[i] = min_pwm
        if info.cl_filter:  # CL firmware misbehaves on these duty values
            if out[i] in (153, 154):
                out[i] = 152
            elif out[i] == 155:
                out[i] = 156
    if dev.right_attach and dev.kind.startswith("slinf"):
        n = dev.fan_count
        out[:n] = list(reversed(out[:n]))
    return out


def pump_rpm_to_timer(rpm: int, kind: str) -> int:
    """Pump speed is set as a timer value; piecewise-linear vendor tables."""
    if kind == "h2s":
        r = float(max(1600, min(3200, rpm)))
        if r <= 1800:
            t = 1590 - (r - 1600) * 0.95
        elif r <= 2000:
            t = 1400 - (r - 1800)
        elif r <= 2200:
            t = 1200 - (r - 2000)
        elif r <= 2400:
            t = 1000 - (r - 2200)
        elif r <= 2600:
            t = 800 - (r - 2400)
        elif r <= 2800:
            t = 580 - (r - 2600) * 1.11
        elif r <= 3000:
            t = 330 - (r - 2800) * 1.2
        else:
            t = 90 - (r - 3000) * 0.45
    else:
        r = float(max(1600, min(2500, rpm)))
        if r <= 1720:
            t = 1500 - (r - 1600) * 1.667
        elif r <= 1870:
            t = 1300 - (r - 1720) * 2.0
        elif r <= 2000:
            t = 1000 - (r - 1870) * 1.23
        elif r <= 2300:
            t = 840 - (r - 2000) * 2.0
        elif r <= 2400:
            t = 240 - (r - 2300) * 1.8
        else:
            t = 60 - (r - 2400) * 0.5
    return int(max(0, min(0xFFFF, t)))


def build_aio_params(
    *,
    pump_rpm: int,
    kind: str,
    cpu_temp: float | None = None,
    cpu_load: float | None = None,
    gpu_temp: float | None = None,
    gpu_load: float | None = None,
    brightness: int = 100,
    theme: int = 0,
    rotation: int = 0,
) -> bytes:
    p = bytearray(AIO_PARAM_LEN)

    def put(idx_val: int, idx_ok: int, value: float | None) -> None:
        if value is not None:
            p[idx_val] = int(max(0, min(99, value)))
            p[idx_ok] = 1

    put(0, 8, cpu_temp)
    put(1, 9, cpu_load)
    put(2, 10, gpu_temp)
    put(3, 11, gpu_load)
    p[6] = 5  # loop interval (seconds) for the firmware's on-screen theme
    p[7] = 1
    white = bytes([0xFF, 0xFF, 0xFF, 0xFF])  # ARGB
    p[13:17] = white
    p[17:21] = white
    p[21:25] = white
    p[25] = max(0, min(100, brightness))
    p[26] = 1
    p[27] = max(0, min(12, theme))
    timer = pump_rpm_to_timer(pump_rpm, kind)
    p[28] = timer >> 8
    p[29] = timer & 0xFF
    p[30] = rotation & 3
    return bytes(p)


def rgb_upload_packets(
    target: bytes, master: bytes, frames: list[list[tuple[int, int, int]]], interval_ms: int
) -> list[bytes]:
    """Build the RF_SET_RGB frame sequence for a looping animation."""
    if not frames:
        raise ValueError("no frames")
    led_count = len(frames[0])
    if not 1 <= led_count <= 255 or any(len(f) != led_count for f in frames):
        raise ValueError("frames must share one LED count between 1 and 255")
    raw = bytearray()
    for frame in frames:
        for r, g, b in frame:
            raw += bytes((r & 0xFF, g & 0xFF, b & 0xFF))
    compressed = tinyuz.compress(bytes(raw))
    if len(compressed) > MAX_RGB_COMPRESSED:
        raise ValueError(f"animation too large after compression ({len(compressed)} bytes); use fewer frames")
    hundredths = max(100, min(6_553_599, int(interval_ms) * 160))  # 1 RF tick = 0.625 ms
    ticks, frac = hundredths // 100, hundredths % 100
    frame_count = len(frames)
    # Effect id: FNV-1a over the content, top bit set (same scheme as L-Connect's custom effects)
    h = 0x811C9DC5
    for byte in compressed + ticks.to_bytes(2, "big") + bytes([frac]) + frame_count.to_bytes(2, "big") + bytes([led_count]) + bytes(5):
        h = ((h ^ byte) * 0x01000193) & 0xFFFFFFFF
    effect = bytearray(h.to_bytes(4, "big"))  # also read back from discovery (record bytes 20..24)
    effect[0] |= 0x80
    total = -(-len(compressed) // RGB_CHUNK_BYTES) + 1
    packets = []
    for index in range(total):
        pkt = bytearray(RF_DATA_SIZE)
        pkt[0] = RF_SELECT
        pkt[1] = RF_SET_RGB
        pkt[2:8] = target
        pkt[8:14] = master
        pkt[14:18] = effect
        pkt[18] = index
        pkt[19] = total
        if index == 0:
            pkt[20:24] = len(compressed).to_bytes(4, "big")
            pkt[25:27] = frame_count.to_bytes(2, "big")
            pkt[27] = led_count
            pkt[32:34] = ticks.to_bytes(2, "big")
            pkt[34] = frac
        else:
            off = (index - 1) * RGB_CHUNK_BYTES
            data = compressed[off : off + RGB_CHUNK_BYTES]
            pkt[20 : 20 + len(data)] = data
        packets.append(bytes(pkt))
    return packets


# ---------------------------------------------------------------------------
# Controller
# ---------------------------------------------------------------------------
class WirelessController:
    POLL_INTERVAL = 1.0
    STALE_AFTER = 15.0

    def __init__(self) -> None:
        self.tx: UsbBulk | None = None
        self.rx: UsbBulk | None = None
        self.master_mac = b"\x00" * 6
        self.channel = 8
        self.devices: dict[str, WirelessDevice] = {}
        self.others: dict[str, WirelessDevice] = {}  # bound to another dongle / unbound
        self._lock = threading.RLock()
        self._pages = 1
        self.last_raw: list[bytes] = []  # raw GetDev records from the last poll, for diag
        self.fan_overrides: dict[str, int] = {}  # device id -> fan count, from config
        self._order: list[str] = []  # our devices in the order the RX reports them
        self._last_frame: tuple[bytes, int, float] | None = None
        self._seq: dict[str, int] = {}
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self.error: str | None = None
        self.listeners: list = []
        self.uploaded_effects: dict[str, tuple[bytes, float]] = {}

    # -- lifecycle -----------------------------------------------------
    @staticmethod
    def present() -> bool:
        return bool(find_all(ids.TX_IDS)) and bool(find_all(ids.RX_IDS))

    def open(self) -> None:
        tx = find_all(ids.TX_IDS)
        rx = find_all(ids.RX_IDS)
        if not tx or not rx:
            raise UsbError("wireless TX and RX dongles not both found")
        self.tx = UsbBulk(tx[0], "Wireless TX")
        self.rx = UsbBulk(rx[0], "Wireless RX")
        self.discover_master()

    def start(self) -> None:
        self._stop.clear()
        self._thread = threading.Thread(target=self._poll_loop, name="wireless-poll", daemon=True)
        self._thread.start()

    def close(self) -> None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=3)
        for h in (self.tx, self.rx):
            if h:
                h.close()

    # -- master discovery -------------------------------------------------
    def discover_master(self) -> None:
        assert self.tx
        channels = [8] * 3 + [c for c in range(2, 39, 2) if c != 8] + list(range(1, 40, 2))
        for ch in channels:
            with self.tx.lock:
                self.tx.flush()
                self.tx.write(bytes([USB_CMD_GET_MAC, ch]) + bytes(62))
                resp = self.tx.read(64, 500)
            if (
                resp
                and len(resp) >= 13
                and resp[0] == USB_CMD_GET_MAC
                and any(resp[1:7])
                and int.from_bytes(resp[7:11], "big") > 1
            ):
                self.master_mac = bytes(resp[1:7])
                self.channel = ch
                log.info("Wireless master %s on channel %d", mac_str(self.master_mac), ch)
                return
        raise UsbError("wireless TX did not answer on any channel")

    # -- discovery --------------------------------------------------------
    def poll(self) -> None:
        assert self.rx
        pages = max(1, min(26, self._pages))
        cmd = bytes([USB_CMD_SEND_RF, pages]) + bytes(62)
        with self.rx.lock:
            self.rx.flush()
            self.rx.write(cmd)
            resp = self.rx.read_until_silence(pages * 512, 100, 10)
        if len(resp) < 4 or resp[0] != USB_CMD_SEND_RF:
            raise UsbError("invalid GetDev reply")
        count = min(resp[1], pages * 10)
        self._pages = max(1, -(-resp[1] // 10))
        self.last_raw = [bytes(resp[4 + i * RECORD_SIZE : 4 + (i + 1) * RECORD_SIZE]) for i in range(count)]
        now = time.monotonic()
        order: list[str] = []
        seen_ours: dict[str, WirelessDevice] = {}
        seen_other: dict[str, WirelessDevice] = {}
        off = 4
        for _ in range(count):
            if off + RECORD_SIZE > len(resp):
                break
            dev = parse_record(resp[off : off + RECORD_SIZE])
            off += RECORD_SIZE
            if not dev:
                continue
            dev.last_seen = now
            if dev.id in self.fan_overrides:
                dev.fan_count = max(0, min(4, int(self.fan_overrides[dev.id])))
            if dev.master_mac == self.master_mac:
                seen_ours[dev.id] = dev
                order.append(dev.id)
            else:
                seen_other[dev.id] = dev
        with self._lock:
            if order:
                self._order = order
            self.devices.update(seen_ours)
            self.others.update(seen_other)
            for table in (self.devices, self.others):
                for key in [k for k, d in table.items() if now - d.last_seen > self.STALE_AFTER]:
                    del table[key]
            for key in seen_ours:
                self.others.pop(key, None)

    def _poll_loop(self) -> None:
        while not self._stop.is_set():
            try:
                self.poll()
                self.error = None
            except UsbError as exc:
                self.error = str(exc)
                log.warning("Wireless poll failed: %s", exc)
                self._try_recover()
            except Exception:  # pragma: no cover - keep the thread alive
                log.exception("wireless poll crashed")
            for cb in list(self.listeners):
                try:
                    cb()
                except Exception:  # pragma: no cover
                    log.exception("wireless listener failed")
            self._stop.wait(self.POLL_INTERVAL)

    def _try_recover(self) -> None:
        for h in (self.rx, self.tx):
            if not h:
                continue
            try:
                h.reopen()
            except UsbError as exc:
                log.debug("reopen failed: %s", exc)

    def snapshot(self) -> list[WirelessDevice]:
        with self._lock:
            return sorted(self.devices.values(), key=lambda d: d.id)

    def get(self, dev_id: str) -> WirelessDevice | None:
        with self._lock:
            return self.devices.get(dev_id)

    # -- RF transmit ------------------------------------------------------
    def _send_frame(self, dev: WirelessDevice, rf: bytes) -> None:
        assert self.tx and len(rf) == RF_DATA_SIZE
        channel = dev.channel if 1 <= dev.channel <= 39 else self.channel
        with self.tx.lock:
            last = self._last_frame
            target, opcode = rf[2:8], rf[1]
            if last and (last[0] != target or last[1] != opcode):
                gap = GAP_AFTER_RGB if last[1] == RF_SET_RGB else GAP_BETWEEN_FRAMES
                wait = gap - (time.monotonic() - last[2])
                if wait > 0:
                    time.sleep(wait)
            for idx in range(RF_DATA_SIZE // RF_CHUNK):
                pkt = bytes([USB_CMD_SEND_RF, idx, channel, dev.rx_type]) + rf[idx * RF_CHUNK : (idx + 1) * RF_CHUNK]
                if self.tx.write(pkt) != 64:
                    raise UsbError("short RF write")
                time.sleep(0.001)
            self._last_frame = (target, opcode, time.monotonic())

    def _header(self, dev: WirelessDevice, opcode: int) -> bytearray:
        rf = bytearray(RF_DATA_SIZE)
        rf[0] = RF_SELECT
        rf[1] = opcode
        rf[2:8] = dev.mac
        rf[8:14] = self.master_mac
        rf[14] = dev.rx_type
        rf[15] = self.channel
        return rf

    def _slot_index(self, dev: WirelessDevice) -> int:
        """1-based position among our devices (the vendor's sensor-group index)."""
        with self._lock:
            order = list(self._order)
        return order.index(dev.id) + 1 if dev.id in order else len(order) + 1

    def _next_seq(self, dev: WirelessDevice) -> int:
        prev = self._seq.get(dev.id, dev.cmd_seq)
        nxt = prev + 1 if prev <= 253 else 1
        self._seq[dev.id] = nxt
        return nxt

    def _require(self, dev_id: str) -> WirelessDevice:
        dev = self.get(dev_id)
        if dev is None:
            raise KeyError(f"wireless device {dev_id} not found (is it bound to this dongle?)")
        return dev

    def set_fan_pwm(self, dev_id: str, pwm: list[int]) -> list[int]:
        """Set per-slot duty 0-255 (slot 3 is the pump on AIOs). Resend at least every second."""
        dev = self._require(dev_id)
        values = apply_pwm_constraints(dev, pwm)
        rf = self._header(dev, RF_PWM)
        rf[16] = self._slot_index(dev)
        rf[17:21] = bytes(values)
        self._send_frame(dev, bytes(rf))
        return values

    def set_aio_params(self, dev_id: str, params: bytes) -> None:
        dev = self._require(dev_id)
        assert len(params) == AIO_PARAM_LEN
        rf = self._header(dev, RF_AIO_PARAMS)
        rf[16] = self._slot_index(dev)
        rf[18 : 18 + AIO_PARAM_LEN] = params
        self._send_frame(dev, bytes(rf))

    def set_mb_sync(self, dev_id: str, enabled: bool) -> None:
        dev = self._require(dev_id)
        rf = self._header(dev, RF_MB_LIGHT_SYNC)
        rf[16] = self._slot_index(dev) - 1
        rf[17] = self._next_seq(dev)
        rf[20] = 1 if enabled else 0
        self._send_frame(dev, bytes(rf))

    def upload_rgb(self, dev_id: str, frames: list[list[tuple[int, int, int]]], interval_ms: int = 50) -> None:
        """Upload a looping RGB animation that the fans then play on their own."""
        dev = self._require(dev_id)
        if dev.led_count and len(frames[0]) != dev.led_count:
            raise ValueError(f"{dev.info.name} expects {dev.led_count} LEDs per frame, got {len(frames[0])}")
        if dev.mb_sync and dev.info.mb_sync:
            self.set_mb_sync(dev_id, False)
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                time.sleep(0.3)
                cur = self.get(dev_id)
                if cur and not cur.mb_sync:
                    break
        packets = rgb_upload_packets(dev.mac, self.master_mac, frames, interval_ms)
        for index, pkt in enumerate(packets):
            repeats = 4 if index == 0 else 1
            for r in range(repeats):
                self._send_frame(dev, pkt)
                if r + 1 < repeats:
                    time.sleep(0.02)
        self.uploaded_effects[dev_id] = (packets[0][14:18], time.monotonic())
        log.info("Uploaded %d-frame RGB loop to %s (%d packets)", len(frames), dev.id, len(packets))
