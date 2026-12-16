"""Thermalright MC-3 Digital (USB 0416:8001): packets, digits, colours, model detection."""

import json
from types import SimpleNamespace

import pytest

from lconnect import sensors
from lconnect.devices import thermalright as tr
from lconnect.usbio import UsbError


# ---------------------------------------------------------------------------
# packets

def test_init_packet():
    pkt = tr.init_packet()
    assert len(pkt) == 64
    assert pkt[:4] == bytes.fromhex("dadbdcdd")
    assert pkt[12] == 1
    assert not any(pkt[4:12]) and not any(pkt[13:])


def test_parse_handshake():
    reply = bytearray(64)
    reply[:4] = tr.MAGIC
    reply[4], reply[5], reply[12] = 1, 128, 1
    assert tr.parse_handshake(bytes(reply)) == (128, 1)
    assert tr.parse_handshake(None) is None
    assert tr.parse_handshake(b"\x00" * 64) is None
    reply[12] = 2  # a data echo, not a handshake reply
    assert tr.parse_handshake(bytes(reply)) is None


def test_frame_packet_and_reports():
    colors = [(255, 128, 0)] * tr.MC3_LED_COUNT
    pkt = tr.frame_packet(colors)
    assert len(pkt) == 20 + 31 * 3
    assert pkt[:4] == tr.MAGIC and pkt[12] == 2
    assert int.from_bytes(pkt[16:18], "little") == 93
    assert pkt[20:23] == bytes((102, 51, 0))  # each channel x 0.4
    reps = tr.reports(pkt)
    assert [len(r) for r in reps] == [64, 64]
    assert b"".join(reps)[: len(pkt)] == pkt
    assert not any(b"".join(reps)[len(pkt):])


def test_wire_order_is_a_permutation():
    assert sorted(tr.MC3_WIRE_ORDER) == list(range(31))
    logical = [(i, 0, 0) for i in range(31)]
    wire = tr.to_wire_order(logical)
    assert wire[0] == (2, 0, 0) and wire[8] == (0, 0, 0) and wire[-1] == (8, 0, 0)


# ---------------------------------------------------------------------------
# digits

def lit_digits(mask):
    """Read the four digits back from a mask."""
    seg_to_char = {frozenset(v): k for k, v in tr.GLYPHS.items()}
    out = ""
    for digit in tr.MC3_DIGITS:
        segs = frozenset(s for s, led in zip(tr.SEGMENT_ORDER, digit) if mask[led])
        out += seg_to_char.get(segs, "?")
    return out


def test_display_temp():
    m = tr.display_mask("temp", {"mem_temp": 42.7})
    assert lit_digits(m) == " 42C"
    assert m[tr.IND_DEGREE] and not m[tr.IND_MT] and not m[tr.IND_G]
    assert lit_digits(tr.display_mask("temp", {"mem_temp": 40.0}, "F")) == "104F"
    assert lit_digits(tr.display_mask("temp", {})) == " --C"


def test_display_speed_and_used():
    m = tr.display_mask("speed", {"mem_speed": 6000})
    assert lit_digits(m) == "6000" and m[tr.IND_MT] and not m[tr.IND_DEGREE]
    assert lit_digits(tr.display_mask("speed", {"mem_speed": None})) == "  --"
    m = tr.display_mask("used", {"mem_used_gb": 17.9})
    assert lit_digits(m) == "  17" and m[tr.IND_G]


def test_circulate():
    spec = {"circulate": True, "interval": 3}
    assert [tr.display_source(spec, t) for t in (0, 3.1, 6.1, 9.1)] == ["temp", "speed", "used", "temp"]
    assert tr.display_source({"display": "used"}, 99) == "used"
    assert tr.display_source({"display": "bogus"}, 0) == "temp"


# ---------------------------------------------------------------------------
# colours

def test_static_brightness_and_off():
    r = tr.ColorRenderer()
    assert r.group_colors({"mode": "static", "color": "#ff0000", "brightness": 50}, 0, {}, 5) == [(127, 0, 0)] * 5
    assert r.group_colors({"mode": "off"}, 0, {}, 5) == [(0, 0, 0)] * 5


def test_breathing_never_fully_dark():
    r = tr.ColorRenderer()
    levels = [r.group_colors({"mode": "breathing", "color": "#ffffff"}, i * 0.03, {}, 1)[0][0] for i in range(66)]
    assert min(levels) >= 50 and max(levels) == 255


def test_rainbow_digits_differ():
    cols = tr.ColorRenderer().group_colors({"mode": "rainbow"}, 1.0, {}, 5)
    assert len(set(cols)) > 1


def test_linked_modes():
    r = tr.ColorRenderer()
    assert r.group_colors({"mode": "temperature"}, 0, {"mem_temp": 45}, 1) == [(0, 255, 0)]
    assert r.group_colors({"mode": "temperature"}, 0, {"mem_temp": 95}, 1) == [(255, 0, 0)]
    # a missing reading keeps the last colour
    assert r.group_colors({"mode": "temperature"}, 0, {}, 1) == [(255, 0, 0)]
    assert r.group_colors({"mode": "load"}, 0, {"ram_used": 20}, 1) == [(0, 255, 255)]


def test_sync_uses_given_frame():
    r = tr.ColorRenderer()
    out = r.group_colors({"mode": "sync", "brightness": 10}, 0, {}, 5, sync_frame=[(1, 2, 3), (4, 5, 6)])
    assert out == [(1, 2, 3), (4, 5, 6), (4, 5, 6), (4, 5, 6), (4, 5, 6)]


def test_compose_only_lights_masked_leds():
    mask = tr.display_mask("used", {"mem_used_gb": 8})
    colors = [(10, 0, 0), (20, 0, 0), (30, 0, 0), (40, 0, 0), (0, 0, 99)]
    out = tr.compose(mask, colors)
    assert out[tr.IND_G] == (0, 0, 99)
    assert out[tr.IND_MT] == (0, 0, 0)
    assert all(out[i] == (40, 0, 0) for i in tr.MC3_DIGITS[3] if mask[i])
    assert all(c == (0, 0, 0) for c, m in zip(out, mask) if not m)


def test_spec_for_merges_defaults_all_and_device():
    cfg = {"thermalright": {"*": {"mode": "rainbow", "unit": "F"}, "dev1": {"mode": "static"}}}
    s = tr.spec_for(cfg, "dev1")
    assert s["mode"] == "static" and s["unit"] == "F" and s["display"] == "temp"
    assert tr.spec_for(cfg, "other")["mode"] == "rainbow"
    assert tr.spec_for({}, "x") == tr.DEFAULT_SPEC


# ---------------------------------------------------------------------------
# model detection

class FakeUsb:
    def __init__(self, replies, fail=False):
        self.replies = list(replies)
        self.writes = []
        self.fail = fail
        self.lock = __import__("threading").RLock()
        self.location = SimpleNamespace(key="bus6-port2")

    def flush(self):
        pass

    def write(self, data, timeout_ms=1000):
        if self.fail:
            raise UsbError("gone")
        self.writes.append(bytes(data))
        return len(data)

    def read(self, size=512, timeout_ms=1000):
        return self.replies.pop(0) if self.replies else None

    def reopen(self):
        self.fail = False

    def close(self):
        pass


def handshake_reply(pm, sub=1):
    r = bytearray(64)
    r[:4] = tr.MAGIC
    r[4], r[5], r[12] = sub, pm, 1
    return bytes(r)


@pytest.fixture(autouse=True)
def state(tmp_path, monkeypatch):
    monkeypatch.setenv("LCONNECT_STATE_DIR", str(tmp_path))
    monkeypatch.setattr(tr.time, "sleep", lambda s: None)
    return tmp_path


def test_identify_live_saves_cache(state):
    dev = tr.ThermalrightLed(None, usb=FakeUsb([handshake_reply(128)]))
    assert dev.identify().key == "mc3"
    assert dev.source == "live" and dev.pm == 128
    assert json.loads((state / "thermalright.json").read_text())["bus6-port2"]["pm"] == 128


def test_identify_uses_cache_when_silent():
    tr.save_cached("bus6-port2", 128, 3)
    dev = tr.ThermalrightLed(None, usb=FakeUsb([]))
    assert dev.identify().key == "mc3"
    assert (dev.source, dev.sub) == ("cached", 3)


def test_identify_assumes_mc3_without_answer_or_cache():
    dev = tr.ThermalrightLed(None, usb=FakeUsb([]))
    assert dev.identify().key == "mc3"
    assert dev.source == "assumed"


def test_identify_unknown_model_and_override():
    dev = tr.ThermalrightLed(None, usb=FakeUsb([handshake_reply(36)]))
    assert dev.identify() is None and dev.pm == 36
    dev = tr.ThermalrightLed(None, usb=FakeUsb([handshake_reply(36)]))
    assert dev.identify("mc3").key == "mc3"


def test_show_sends_and_skips_repeats():
    usb = FakeUsb([])
    dev = tr.ThermalrightLed(None, usb=usb)
    frame = tr.compose(tr.display_mask("temp", {"mem_temp": 40}), [(255, 0, 0)] * 5)
    assert dev.show(frame) is True
    assert len(usb.writes) == 2 and all(len(w) == 64 for w in usb.writes)
    assert dev.show(frame) is False  # unchanged within the keep-alive window
    usb.fail = True
    assert dev.show([(0, 0, 0)] * 31) is True  # reopens once and resends
    assert len(usb.writes) == 4


# ---------------------------------------------------------------------------
# memory readings

def smbios17(size=16384, rated=4800, configured=6000, ext=False):
    raw = bytearray(0x5C)
    raw[0], raw[1] = 17, 0x5C
    raw[0x0C:0x0E] = size.to_bytes(2, "little")
    if ext:
        raw[0x15:0x17] = (0xFFFF).to_bytes(2, "little")
        raw[0x20:0x22] = (0xFFFF).to_bytes(2, "little")
        raw[0x54:0x58] = rated.to_bytes(4, "little")
        raw[0x58:0x5C] = configured.to_bytes(4, "little")
    else:
        raw[0x15:0x17] = rated.to_bytes(2, "little")
        raw[0x20:0x22] = configured.to_bytes(2, "little")
    return bytes(raw)


def test_dmi_memory_speed():
    assert sensors.dmi_memory_speed(smbios17()) == 6000
    assert sensors.dmi_memory_speed(smbios17(configured=0)) == 4800
    assert sensors.dmi_memory_speed(smbios17(rated=70000, configured=68000, ext=True)) == 68000
    assert sensors.dmi_memory_speed(smbios17(size=0)) is None
    assert sensors.dmi_memory_speed(b"\x04" + bytes(40)) is None


def test_dmi_memory_info(tmp_path):
    for i, raw in enumerate([smbios17(), smbios17(size=0), smbios17()]):
        d = tmp_path / f"17-{i}"
        d.mkdir()
        (d / "raw").write_bytes(raw)
    assert sensors.dmi_memory_info(str(tmp_path)) == {"speed_mts": 6000, "modules": 2}
    assert sensors.dmi_memory_info(str(tmp_path / "missing")) is None


def test_stored_memory_info(tmp_path):
    p = tmp_path / "memory.json"
    assert sensors.stored_memory_info([str(p)]) is None
    p.write_text(json.dumps({"speed_mts": 6400, "modules": 2}))
    assert sensors.stored_memory_info([str(p)])["speed_mts"] == 6400
