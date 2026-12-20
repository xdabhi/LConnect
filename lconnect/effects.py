"""RGB effects rendered on the host.

An effect spec is a dict::

    {"effect": "rainbow_wave", "colors": ["#ff0000", "#0000ff"],
     "speed": 50, "brightness": 80, "direction": "cw"}

``frame(spec, t, zones)`` returns one frame for a device whose LEDs are split
into ``zones`` (e.g. one ring per fan). Wireless fans get a whole looping
animation uploaded once (``loop_frames``); everything else (OpenRGB
devices, the 8.8" screen frame) is streamed by calling ``frame`` repeatedly.
"""

from __future__ import annotations

import colorsys
import math
import random

RGB = tuple[int, int, int]

EFFECTS = {
    "off": "Off",
    "static": "Static",
    "breathing": "Breathing",
    "color_cycle": "Color cycle",
    "rainbow": "Rainbow",
    "rainbow_wave": "Rainbow wave",
    "spin": "Spin",
    "meteor": "Meteor",
    "wave": "Color wave",
    "twinkle": "Twinkle",
    "gradient": "Gradient",
}

ANIMATED = {k for k in EFFECTS if k not in ("off", "static", "gradient")}


def parse_color(text: str | list | tuple) -> RGB:
    if isinstance(text, (list, tuple)):
        return (int(text[0]), int(text[1]), int(text[2]))
    t = text.strip().lstrip("#")
    if len(t) == 3:
        t = "".join(c * 2 for c in t)
    return (int(t[0:2], 16), int(t[2:4], 16), int(t[4:6], 16))


def to_hex(c: RGB) -> str:
    return "#%02x%02x%02x" % c


def period_seconds(speed: int) -> float:
    """speed 1..100 -> period 10 s .. 0.75 s (log scale)."""
    s = max(1, min(100, int(speed))) / 100
    return 10.0 * (0.075 ** s)


def _hsv(h: float, s: float = 1.0, v: float = 1.0) -> RGB:
    r, g, b = colorsys.hsv_to_rgb(h % 1.0, s, v)
    return (int(r * 255), int(g * 255), int(b * 255))


def _mix(a: RGB, b: RGB, f: float) -> RGB:
    return (int(a[0] + (b[0] - a[0]) * f), int(a[1] + (b[1] - a[1]) * f), int(a[2] + (b[2] - a[2]) * f))


def _scale(c: RGB, f: float) -> RGB:
    f = max(0.0, min(1.0, f))
    return (int(c[0] * f), int(c[1] * f), int(c[2] * f))


def _palette(spec: dict) -> list[RGB]:
    cols = [parse_color(c) for c in spec.get("colors") or []]
    return cols or [(255, 0, 0)]


def _pick(cols: list[RGB], x: float) -> RGB:
    """Smoothly walk through a palette, x in [0,1)."""
    n = len(cols)
    if n == 1:
        return cols[0]
    pos = (x % 1.0) * n
    i = int(pos)
    return _mix(cols[i % n], cols[(i + 1) % n], pos - i)


def spec_animated(spec: dict) -> bool:
    """True if the effect, or any part's own effect, moves."""
    regions = spec.get("regions") or {}
    return spec.get("effect") in ANIMATED or any(isinstance(p, dict) and p.get("effect") in ANIMATED for p in regions.values())


def zoned_frame(spec: dict, t: float, zones: list[int]) -> list[RGB]:
    """A frame for a device made of zones (an OpenRGB motherboard's headers): the
    whole-device effect, with each zone that has its own entry under "regions"
    ("zone:0", "zone:1"...) drawn with that instead."""
    whole = {k: v for k, v in spec.items() if k != "regions"}
    out = frame(whole, t, zones)
    regions = spec.get("regions") or {}
    start = 0
    for i, n in enumerate(zones):
        own = regions.get(f"zone:{i}")
        if isinstance(own, dict) and own:
            out[start:start + n] = [(0, 0, 0)] * n if own.get("effect") == "none" else frame(own, t, [n])
        start += n
    return out


def frame(spec: dict, t: float, zones: list[int]) -> list[RGB]:
    effect = spec.get("effect", "static")
    cols = _palette(spec)
    bright = max(0, min(100, int(spec.get("brightness", 100)))) / 100
    period = period_seconds(spec.get("speed", 50))
    phase = (t / period) % 1.0
    if spec.get("direction", "cw") == "ccw":
        phase = -phase
    total = sum(zones) or 0
    out: list[RGB] = []

    if effect == "off" or total == 0:
        return [(0, 0, 0)] * total
    if effect == "static":
        out = [cols[0]] * total
    elif effect == "gradient":
        out = [_pick(cols + [cols[0]] if len(cols) > 1 else cols, i / max(1, total)) for i in range(total)]
    elif effect == "breathing":
        level = 0.5 - 0.5 * math.cos(2 * math.pi * phase)
        color = _pick(cols, math.floor(t / period) / len(cols)) if len(cols) > 1 else cols[0]
        out = [_scale(color, 0.03 + 0.97 * level)] * total
    elif effect == "color_cycle":
        out = [_pick(cols if len(cols) > 1 else [cols[0], (0, 0, 0)], phase)] * total
    elif effect == "rainbow":
        out = [_hsv(phase)] * total
    elif effect == "rainbow_wave":
        out = [_hsv(phase + i / max(1, total)) for i in range(total)]
    elif effect == "wave":
        out = [_pick(cols + ([(0, 0, 0)] if len(cols) == 1 else []), phase + i / max(1, total)) for i in range(total)]
    elif effect in ("spin", "meteor"):
        tail = 0.35 if effect == "spin" else 0.6
        for zi, n in enumerate(zones):
            color = cols[zi % len(cols)]
            for i in range(n):
                d = (phase - i / n) % 1.0
                f = max(0.0, 1.0 - d / tail)
                f = f * f if effect == "meteor" else f
                out.append(_scale(color, f))
    elif effect == "twinkle":
        # deterministic per-LED twinkles so the loop is seamless
        for i in range(total):
            rnd = random.Random(i * 7919)
            offset = rnd.random()
            color = cols[rnd.randrange(len(cols))]
            x = (phase * 2 + offset) % 1.0
            f = max(0.0, math.sin(math.pi * x * 3)) if x < 1 / 3 else 0.0
            out.append(_scale(color, f))
    else:
        out = [cols[0]] * total

    if bright < 1.0:
        out = [_scale(c, bright) for c in out]
    return out


def loop_frames(spec: dict, zones: list[int], max_frames: int = 90) -> tuple[list[list[RGB]], int]:
    """One seamless period as (frames, interval_ms) for hardware playback."""
    effect = spec.get("effect", "static")
    if effect not in ANIMATED:
        return [frame(spec, 0.0, zones)], 1000
    period = period_seconds(spec.get("speed", 50))
    if effect == "breathing" and len(_palette(spec)) > 1:
        period *= len(_palette(spec))  # walk through every colour once
    n = max(8, min(max_frames, int(period / 0.04)))
    interval = max(10, int(period * 1000 / n))
    frames = []
    for k in range(n):
        frames.append(frame(spec, k * period / n, zones))
    return frames, interval
