"""Custom LCD layouts: modules placed anywhere on the screen.

A screen spec in "sensors" mode may carry a ``modules`` list.  Each module is
a dict; anything it leaves out takes the value in :data:`MODULE_DEFAULTS`::

    {"type": "value", "metric": "cpu_temp", "x": 0.70, "y": 0.16,
     "anchor": "mm", "size": 0.12, "style": "inline"}

Positions are fractions of the logical canvas (0..1, left/top = 0), so a
layout survives a change of rotation.  ``x``/``y`` is where the module's
``anchor`` point lands: the first letter is horizontal (l, m, r), the second
vertical (t, m, b).  ``size`` is a fraction of the canvas height:

* gauge: diameter of the ring
* value: height of the number's font
* bar: height of the label font (``width`` is the bar length, a fraction of
  the canvas width)
* clock: font height (digital) or diameter (analog)
* text: font height
* line: length

When ``modules`` is missing (``None``), :func:`default_modules` rebuilds the
classic dashboard from ``metrics``, so older configs look as they did.

The modules draw over ``bg_path`` (an image, GIF or video, chosen by file
extension) or, when that is empty, over the solid ``background`` colour.
"""

from __future__ import annotations

import datetime as _dt
import logging
import math
import os
import time

from PIL import Image, ImageDraw

from .effects import parse_color
from .sensors import METRICS

log = logging.getLogger(__name__)

MODULE_TYPES = {
    "gauge": "Gauge ring",
    "value": "Readout",
    "bar": "Bar",
    "clock": "Clock / date",
    "text": "Text",
    "line": "Line",
}

STYLES = {
    "gauge": {"hero": "Label inside, above", "tile": "Label inside, below"},
    "value": {"stack": "Label under the number", "above": "Label over the number", "inline": "Label, number, unit in a row"},
    "bar": {"bar": "Label and value over a bar"},
    "clock": {"digital": "Digital", "analog": "Analog"},
    "text": {"text": "Text"},
    "line": {"v": "Vertical", "h": "Horizontal"},
}

ANCHORS = ["lt", "mt", "rt", "lm", "mm", "rm", "lb", "mb", "rb"]

MODULE_DEFAULTS: dict = {
    "type": "value",
    "metric": "cpu_temp",
    "x": 0.5,
    "y": 0.5,
    "anchor": "mm",
    "size": 0.12,
    "style": None,          # None = the type's first style
    "label": "",            # "" = the sensor's own name
    "show_label": True,
    "show_unit": True,
    "uppercase": None,      # None = upper case on gauges only
    "color": "#ffffff",     # numbers, clock, text
    "label_color": "#aab4c3",
    "unit_color": None,     # None = accent on gauges, else the number colour
    "accent": None,         # None = the screen's accent colour
    "track": None,          # None = automatic: from the accent and the background behind it
    "bold": True,
    "italic": False,
    "font": "",             # font family key ("" = the layout's font, see render.FONT_FAMILIES)
    "ring": None,           # gauge ring thickness, fraction of the diameter (None = style default)
    "label_size": None,     # label font as a fraction of the number font (None = style default)
    "width": 0.42,          # bar length (fraction of canvas width)
    "format": "%H:%M",      # clock (strftime)
    "text": "",             # text module
    "shadow": False,        # dark outline around text, for busy backgrounds
    "shadow_color": "#000000",
    "warn_above": None,     # value above which the number turns warn_color
    "warn_color": "#ff5050",
}

VIDEO_EXTS = (".mp4", ".mkv", ".webm", ".mov", ".avi", ".m4v", ".mpg", ".mpeg", ".ts")

# Gauge geometry, as fractions of the ring diameter.  "hero" matches the
# classic single big gauge, "tile" the gauges of the wide 8.8" dashboard.
_GAUGE = {
    "hero": {"ring": 0.07, "value": (-0.0348, 115 / 414), "label": (-0.2319, 28 / 414), "unit": (0.1450, 0.085)},
    "tile": {"ring": 0.105, "value": (-0.02, 0.30), "unit": (0.205, 0.11), "label": (0.43, 0.08)},
}


# ---------------------------------------------------------------------------
# helpers
def _font(size: float, bold: bool, m: dict | None = None):
    """A font for module m: its italic flag and its font family (or the layout's)."""
    from .render import font  # late import: render imports this module

    italic = bool(m and m.get("italic"))
    family = (m or {}).get("_family") or ""
    return font(max(6, int(size)), bool(bold), italic, family)


def _float(v, default: float, lo: float | None = None, hi: float | None = None) -> float:
    try:
        f = float(v)
        if math.isnan(f):
            raise ValueError
    except (TypeError, ValueError):
        f = default
    if lo is not None:
        f = max(lo, f)
    if hi is not None:
        f = min(hi, f)
    return f


def _color(v, default):
    try:
        return parse_color(v) if v else parse_color(default) if isinstance(default, str) else default
    except (ValueError, TypeError, IndexError):
        return parse_color(default) if isinstance(default, str) else default


def normalize_module(m: dict) -> dict:
    """Fill in defaults and coerce bad values so a hand-edited config can't crash the renderer."""
    out = {**MODULE_DEFAULTS, **(m if isinstance(m, dict) else {})}
    if out["type"] not in MODULE_TYPES:
        out["type"] = "text"
        out["text"] = out.get("text") or "?"
    styles = STYLES[out["type"]]
    if out.get("style") not in styles:
        out["style"] = next(iter(styles))
    if out.get("anchor") not in ANCHORS:
        out["anchor"] = "mm"
    out["x"] = _float(out["x"], 0.5, -0.5, 1.5)
    out["y"] = _float(out["y"], 0.5, -0.5, 1.5)
    out["size"] = _float(out["size"], 0.12, 0.005, 2.0)
    out["width"] = _float(out["width"], 0.42, 0.01, 2.0)
    if out["label_size"] is not None:
        out["label_size"] = _float(out["label_size"], 0.5, 0.1, 2.0)
    if out["warn_above"] is not None:
        try:
            out["warn_above"] = float(out["warn_above"])
        except (TypeError, ValueError):
            out["warn_above"] = None
    if out["ring"] is not None:
        out["ring"] = _float(out["ring"], 0.07, 0.01, 0.45)
    out["italic"] = bool(out.get("italic"))
    out["font"] = str(out.get("font") or "")
    if out["uppercase"] is None:
        out["uppercase"] = out["type"] == "gauge"
    out["metric"] = str(out.get("metric") or "cpu_temp")
    out["format"] = str(out.get("format") or "%H:%M")
    out["text"] = str(out.get("text") or "")
    out["label"] = str(out.get("label") or "")
    return out


def metric_text(metric: str, value: float | None) -> tuple[str, str, str]:
    label, unit = METRICS.get(metric, (metric.split("/")[-1], "°C" if metric.startswith("hwmon:") else ""))
    if value is None:
        return label, "--", unit
    return label, f"{value:.1f}" if unit == "GB" else f"{value:.0f}", unit


def gauge_fraction(metric: str, value: float | None) -> float:
    if value is None:
        return 0.0
    _, unit = METRICS.get(metric, ("", "°C"))
    if unit == "%":
        return value / 100
    if unit == "°C":
        lo, hi = (20, 50) if metric == "coolant_temp" else (20, 100)
        return (value - lo) / (hi - lo)
    if unit == "RPM":
        return value / 3200
    if unit == "MHz":
        return value / 6000
    if unit == "MT/s":
        return value / 8000
    return 0.0


# A background whose average brightness (0-255) behind a module is above this
# counts as light, and the automatic track colour turns light to match.
LIGHT_GROUND = 140


def luma(rgb) -> float:
    r, g, b = rgb[:3]
    return 0.299 * r + 0.587 * g + 0.114 * b


def track_color(accent, ground=None) -> tuple[int, int, int]:
    """The unfilled part of rings and bars, and the default divider colour.

    A quarter of the accent mixed into a dark grey, or, when ``ground`` (the
    average colour behind the module) is light, into a slightly darker shade
    of that colour, so the track reads as a soft tint of a light background
    instead of a dark blotch on it."""
    if ground is not None and luma(ground) > LIGHT_GROUND:
        base = tuple(int(c * 0.8) for c in ground[:3])
    else:
        base = (40, 44, 52)
    return tuple(int(c * 0.25 + b * 0.75) for c, b in zip(accent, base))


# ---------------------------------------------------------------------------
# module drawing.  Each _draw_* returns (width, height, ops) where ops are
# callables taking (draw, ox, oy) so the box is known before anything is drawn.
class _Ctx:
    def __init__(self, size, spec, values, now, ground=None) -> None:
        self.w, self.h = size
        self.values = values
        self.now = now
        self.accent = _color(spec.get("accent"), "#00d1ff")
        self.font = str(spec.get("font") or "")
        # what the modules sit on: the (dimmed) background picture, else its colour
        self.ground = ground if ground is not None and ground.size == tuple(size) else None
        self.ground_color = _color(spec.get("background"), "#05070c")

    def ground_at(self, box) -> tuple[int, int, int]:
        """Average colour of the background under ``box`` (x0, y0, x1, y1)."""
        if self.ground is None:
            return self.ground_color
        x0, y0 = max(0, int(box[0])), max(0, int(box[1]))
        x1, y1 = min(self.w, int(math.ceil(box[2]))), min(self.h, int(math.ceil(box[3])))
        if x1 <= x0 or y1 <= y0:
            return self.ground_color
        return self.ground.crop((x0, y0, x1, y1)).convert("RGB").resize((1, 1), Image.BOX).getpixel((0, 0))


def _track(m, ctx, accent, box):
    """The module's own track colour, or the automatic one for what's behind box."""
    if m["track"]:
        return _color(m["track"], track_color(accent))
    return track_color(accent, ctx.ground_at(box))


# Rings, bar ends and clock hands are drawn on a canvas this many times larger
# and shrunk onto the overlay, so their edges get soft (anti-aliased) pixels
# like the Windows app instead of hard stair steps.
SMOOTH = 4


def _smooth(d, box, paint):
    """Run paint(draw, scale, x0, y0) on a SMOOTH-times canvas covering box, then
    shrink it and blend it into the image behind d.  paint draws in canvas
    pixels: a point (x, y) of the overlay is ((x - x0) * scale, (y - y0) * scale)."""
    target = getattr(d, "_image", None)
    s = SMOOTH
    if target is None or s <= 1:  # no image to blend into: draw as before
        paint(d, 1, 0, 0)
        return
    x0, y0 = int(math.floor(box[0])) - 1, int(math.floor(box[1])) - 1
    x1, y1 = int(math.ceil(box[2])) + 2, int(math.ceil(box[3])) + 2
    w, h = x1 - x0, y1 - y0
    if w <= 0 or h <= 0:
        return
    layer = Image.new("RGBA", (w * s, h * s), (0, 0, 0, 0))
    paint(ImageDraw.Draw(layer), s, x0, y0)
    # shrink with premultiplied alpha so edges don't pick up a dark fringe
    layer = layer.convert("RGBa").reduce(s).convert("RGBA")
    # keep only the part that lands on the screen
    cx0, cy0 = max(0, x0), max(0, y0)
    cx1, cy1 = min(target.width, x1), min(target.height, y1)
    if cx1 <= cx0 or cy1 <= cy0:
        return
    part = layer.crop((cx0 - x0, cy0 - y0, cx1 - x0, cy1 - y0))
    target.alpha_composite(part, (cx0, cy0))


def _text_op(xy, text, fnt, fill, anchor, m):
    stroke = max(1, round(fnt.size * 0.045)) if m["shadow"] else 0
    shadow = _color(m["shadow_color"], "#000000")

    def op(d, ox, oy):
        d.text((ox + xy[0], oy + xy[1]), text, font=fnt, fill=fill, anchor=anchor,
               stroke_width=stroke, stroke_fill=shadow if stroke else None)
    return op


def _line_h(fnt) -> int:
    a, b = fnt.getmetrics()
    return a + b


def _colors(m, ctx, metric_value):
    accent = _color(m["accent"], ctx.accent)
    color = _color(m["color"], "#ffffff")
    if m["warn_above"] is not None and metric_value is not None and metric_value > m["warn_above"]:
        color = accent = _color(m["warn_color"], "#ff5050")
    track = _color(m["track"], track_color(accent))
    return accent, color, track


def _label(m, default: str) -> str:
    text = m["label"] or default
    return text.upper() if m["uppercase"] else text


def _draw_gauge(m, ctx):
    D = max(8, int(round(m["size"] * ctx.h)))
    v = ctx.values.get(m["metric"])
    accent, color, track = _colors(m, ctx, v)
    label, val, unit = metric_text(m["metric"], v)
    g = _GAUGE[m["style"]]
    width = max(2, int(round(D * (m["ring"] or g["ring"]))))
    frac = max(0.0, min(1.0, gauge_fraction(m["metric"], v)))
    unit_col = _color(m["unit_color"], accent)
    label_col = _color(m["label_color"], "#aab4c3")
    ops = []

    def ring(d, ox, oy):
        track = _track(m, ctx, accent, (ox, oy, ox + D, oy + D))

        def paint(dd, s, x0, y0):
            box = ((ox - x0) * s, (oy - y0) * s, (ox - x0 + D) * s - 1, (oy - y0 + D) * s - 1)
            if m["shadow"]:
                dd.arc(box, 135, 405, fill=_color(m["shadow_color"], "#000000"), width=(width + 4) * s)
            dd.arc(box, 135, 405, fill=track, width=width * s)
            if frac > 0:
                dd.arc(box, 135, 135 + 270 * frac, fill=accent, width=width * s)
        _smooth(d, (ox, oy, ox + D, oy + D), paint)
    ops.append(ring)
    c = D / 2
    oy, fs = g["value"]
    ops.append(_text_op((c, c + oy * D), val, _font(fs * D, m["bold"], m), color, "mm", m))
    if m["show_unit"] and unit:
        oy, fs = g["unit"]
        ops.append(_text_op((c, c + oy * D), unit, _font(fs * D, False, m), unit_col, "mm", m))
    if m["show_label"]:
        oy, fs = g["label"]
        ops.append(_text_op((c, c + oy * D), _label(m, label), _font(fs * D, True, m), label_col, "mm", m))
    return D, D, ops


def _draw_value(m, ctx):
    fs = m["size"] * ctx.h
    v = ctx.values.get(m["metric"])
    accent, color, _ = _colors(m, ctx, v)
    label, val, unit = metric_text(m["metric"], v)
    label = _label(m, label)
    unit_col = _color(m["unit_color"], color)
    label_col = _color(m["label_color"], "#aab4c3")
    nf = _font(fs, m["bold"], m)
    ops = []
    if m["style"] == "inline":
        lf = _font(fs * (m["label_size"] or 0.45), True, m)
        uf = _font(fs * 0.32, m["bold"], m)
        gap = fs * 0.18
        lw = lf.getlength(label) if m["show_label"] else 0
        nw = nf.getlength(val)
        uw = uf.getlength(unit) if m["show_unit"] and unit else 0
        w = lw + (gap if lw else 0) + nw + (gap * 0.4 + uw if uw else 0)
        asc, desc = nf.getmetrics()
        h = asc + desc
        base = asc  # baseline of the number, from the top of the box
        x = 0.0
        if lw:
            ops.append(_text_op((x, base - fs * 0.30), label, lf, label_col, "lm", m))
            x += lw + gap
        ops.append(_text_op((x, base), val, nf, color, "ls", m))
        x += nw + gap * 0.4
        if uw:
            cap = nf.getbbox("0", anchor="ls")[1]  # negative: cap height above baseline
            ops.append(_text_op((x, base + cap), unit, uf, unit_col, "lt", m))
        return int(math.ceil(w)), int(h), ops
    # stack / above: number (+unit in the same font) on one line, label on the other
    num = val + (unit if m["show_unit"] and unit not in ("RPM", "MHz") else "")
    if m["show_unit"] and unit in ("RPM", "MHz"):
        num = f"{val} {unit}"
    lfs = fs * (m["label_size"] or 0.636)
    lf = _font(lfs, False, m)
    nw = nf.getlength(num)
    lw = lf.getlength(label) if m["show_label"] else 0
    w = max(nw, lw)
    a = fs * 0.6
    hx, ha = {"l": (0, "lm"), "m": (w / 2, "mm"), "r": (w, "rm")}[m["anchor"][0]]  # lines line up on the anchor side
    if not m["show_label"]:
        ops.append(_text_op((hx, a), num, nf, color, ha, m))
        return int(math.ceil(w)), int(math.ceil(a * 2)), ops
    la = lfs * 0.6
    step = a + la + fs * 0.108
    h = step + a + la
    if m["style"] == "above":
        top, bottom, ys = (label, lf, label_col), (num, nf, color), (la, la + step)
    else:
        top, bottom, ys = (num, nf, color), (label, lf, label_col), (a, a + step)
    ops.append(_text_op((hx, ys[0]), top[0], top[1], top[2], ha, m))
    ops.append(_text_op((hx, ys[1]), bottom[0], bottom[1], bottom[2], ha, m))
    return int(math.ceil(w)), int(math.ceil(h)), ops


def _draw_bar(m, ctx):
    fs = m["size"] * ctx.h
    v = ctx.values.get(m["metric"])
    accent, color, track = _colors(m, ctx, v)
    label, val, unit = metric_text(m["metric"], v)
    label = _label(m, label)
    lf = _font(fs, m["bold"], m)
    W = max(8, int(round(m["width"] * ctx.w)))
    thick = max(2, int(round(fs * 0.7)))
    gap = max(1, int(round(fs * 0.4)))
    lh = _line_h(lf)
    h = lh + gap + thick
    frac = max(0.0, min(1.0, gauge_fraction(m["metric"], v)))
    label_col = _color(m["label_color"], "#aab4c3")
    ops = []
    if m["show_label"]:
        ops.append(_text_op((0, 0), label, lf, label_col, "la", m))
    num = val + (f" {unit}" if m["show_unit"] and unit else "")
    ops.append(_text_op((W, 0), num, lf, color, "ra", m))
    y0 = lh + gap

    def bar(d, ox, oy):
        track = _track(m, ctx, accent, (ox, oy + y0, ox + W, oy + y0 + thick))

        def paint(dd, s, px, py):
            def rect(a, b, c, e):  # overlay pixels a..c, b..e (inclusive) on the big canvas
                return ((a - px) * s, (b - py) * s, (c - px + 1) * s - 1, (e - py + 1) * s - 1)
            r = thick / 2 * s
            if m["shadow"]:
                dd.rounded_rectangle(rect(ox - 1, oy + y0 - 1, ox + W, oy + y0 + thick), r + s,
                                     fill=_color(m["shadow_color"], "#000000"))
            dd.rounded_rectangle(rect(ox, oy + y0, ox + W - 1, oy + y0 + thick - 1), r, fill=track)
            fw = int(round(W * frac))
            if fw >= thick:
                dd.rounded_rectangle(rect(ox, oy + y0, ox + fw - 1, oy + y0 + thick - 1), r, fill=accent)
            elif fw > 0:
                dd.ellipse(rect(ox, oy + y0, ox + thick - 1, oy + y0 + thick - 1), fill=accent)
        _smooth(d, (ox - 1, oy + y0 - 1, ox + W + 1, oy + y0 + thick + 1), paint)
    ops.append(bar)
    return W, h, ops


def _draw_clock(m, ctx):
    color = _color(m["color"], "#ffffff")
    accent = _color(m["accent"], ctx.accent)
    if m["style"] == "analog":
        D = max(16, int(round(m["size"] * ctx.h)))
        now = ctx.now

        def face(d, ox, oy):
            _smooth(d, (ox - 2, oy - 2, ox + D + 2, oy + D + 2),
                    lambda dd, s, x0, y0: _clock_face(dd, s, (ox - x0) * s, (oy - y0) * s))

        def _clock_face(d, s, ox, oy):
            r = D / 2 * s
            cx, cy = ox + r, oy + r
            for i in range(60):
                a = math.radians(i * 6 - 90)
                inner = r * (0.88 if i % 5 else 0.80)
                d.line([(cx + inner * math.cos(a), cy + inner * math.sin(a)), (cx + r * math.cos(a), cy + r * math.sin(a))],
                       fill=accent if i % 5 == 0 else (90, 95, 110), width=max(1, round(D / 120 * (2 if i % 5 == 0 else 1))) * s)
            for frac, length, wd, col in (
                ((now.hour % 12 + now.minute / 60) / 12, 0.5, D / 40, color),
                ((now.minute + now.second / 60) / 60, 0.72, D / 57, color),
                (now.second / 60, 0.78, D / 133, accent),
            ):
                a = math.radians(frac * 360 - 90)
                d.line([(cx, cy), (cx + r * length * math.cos(a), cy + r * length * math.sin(a))], fill=col, width=max(1, round(wd)) * s)
            k = max(2, D / 44) * s
            d.ellipse((cx - k, cy - k, cx + k, cy + k), fill=accent)
        return D, D, [face]
    fnt = _font(m["size"] * ctx.h, m["bold"], m)
    try:
        text = ctx.now.strftime(m["format"])
    except ValueError:
        text = ctx.now.strftime("%H:%M")
    w = fnt.getlength(text)
    return int(math.ceil(w)), _line_h(fnt), [_text_op((0, 0), text, fnt, color, "la", m)]


def _draw_text(m, ctx):
    fnt = _font(m["size"] * ctx.h, m["bold"], m)
    lines = (m["text"] or " ").split("\n")
    lh = _line_h(fnt)
    w = max(fnt.getlength(s) for s in lines)
    color = _color(m["color"], "#ffffff")
    align = {"l": ("la", 0), "m": ("ma", w / 2), "r": ("ra", w)}[m["anchor"][0]]
    ops = [_text_op((align[1], i * lh), s, fnt, color, align[0], m) for i, s in enumerate(lines)]
    return int(math.ceil(w)), lh * len(lines), ops


def _draw_line(m, ctx):
    length = max(1, int(round(m["size"] * ctx.h)))
    thick = max(1, int(round(ctx.h * 0.00625)))
    w, h = (thick, length) if m["style"] == "v" else (length, thick)

    def op(d, ox, oy):
        # accent unset: the automatic track colour for what's behind the line
        col = _color(m["accent"], track_color(ctx.accent, ctx.ground_at((ox, oy, ox + w, oy + h))))
        d.rectangle((ox, oy, ox + w - 1, oy + h - 1), fill=col)
    return w, h, [op]


_DRAW = {"gauge": _draw_gauge, "value": _draw_value, "bar": _draw_bar, "clock": _draw_clock, "text": _draw_text, "line": _draw_line}


def place(m: dict, box_w: int, box_h: int, size: tuple[int, int]) -> tuple[int, int]:
    """Top-left corner of a box_w x box_h module whose anchor sits at (x, y)."""
    w, h = size
    px, py = m["x"] * w, m["y"] * h
    ax, ay = m["anchor"][0], m["anchor"][1]
    left = px - {"l": 0, "m": box_w / 2, "r": box_w}[ax]
    top = py - {"t": 0, "m": box_h / 2, "b": box_h}[ay]
    return int(round(left)), int(round(top))


def anchor_point(m: dict, box: tuple[int, int, int, int], size: tuple[int, int]) -> tuple[float, float]:
    """Inverse of place(): the (x, y) fractions that put the module's box at ``box``."""
    x0, y0, x1, y1 = box
    ax, ay = m["anchor"][0], m["anchor"][1]
    px = x0 + {"l": 0, "m": (x1 - x0) / 2, "r": x1 - x0}[ax]
    py = y0 + {"t": 0, "m": (y1 - y0) / 2, "b": y1 - y0}[ay]
    return px / size[0], py / size[1]


# ---------------------------------------------------------------------------
def default_modules(size: tuple[int, int], spec: dict) -> list[dict]:
    """The classic dashboard, expressed as modules (used when a spec has none)."""
    w, h = size
    metrics = [m for m in spec.get("metrics") or ["cpu_temp"]][:6]
    mods: list[dict] = []
    if w <= h * 1.4:
        pad = int(w * 0.07)
        D = w - 2 * pad
        mods.append({"type": "gauge", "style": "hero", "metric": metrics[0], "x": 0.5, "y": 0.5, "anchor": "mm", "size": D / h})
        rest = metrics[1:4]
        if rest:
            slot = 0.56 / len(rest)
            for i, met in enumerate(rest):
                mods.append({
                    "type": "value", "style": "stack", "metric": met, "x": 0.22 + slot * (i + 0.5),
                    "y": 0.72 - 0.6 * 0.055, "anchor": "mt", "size": 0.055,
                    "color": "#ebeef5", "label_color": "#8c96a5", "bold": True,
                })
    else:
        n = max(1, min(5, len(metrics)))
        clock_w = int(w * 0.18)
        tile_w = (w - clock_w) / n
        g = min(int(tile_w * 0.8), int(h * 0.78))
        for i, met in enumerate(metrics[:n]):
            mods.append({"type": "gauge", "style": "tile", "metric": met, "x": tile_w * (i + 0.5) / w, "y": 0.5,
                         "anchor": "mm", "size": g / h})
        cx = (w - clock_w / 2) / w
        mods.append({"type": "line", "style": "v", "x": (w - clock_w) / w, "y": 0.5, "anchor": "mm", "size": 0.6})
        mods.append({"type": "clock", "style": "digital", "format": "%H:%M", "x": cx, "y": 0.45, "anchor": "mm", "size": 0.20})
        mods.append({"type": "clock", "style": "digital", "format": "%a %d %b", "x": cx, "y": 0.62, "anchor": "mm",
                     "size": 0.07, "bold": False, "color": "#aab4c3"})
    return mods


_INK = {"color": "#1c1c1e", "label_color": "#b3261e", "accent": "#1c1c1e", "track": "#d6d2c8", "warn_color": "#b3261e"}

# Ready-made layouts for the 480x480 HydroShift II LCD.  None = classic dashboard.
PRESETS: dict[str, tuple[str, list[dict] | None]] = {
    "classic": ("Classic dashboard", None),
    "ink_panels": ("Two framed panels (ink style)", [
        {**_INK, "type": "value", "style": "inline", "metric": "cpu_temp", "label": "CPU Temp", "x": 0.396, "y": 0.183,
         "anchor": "lm", "size": 0.121, "warn_above": 85},
        {**_INK, "type": "value", "style": "inline", "metric": "gpu_temp", "label": "GPU Temp", "x": 0.396, "y": 0.496,
         "anchor": "lm", "size": 0.121, "warn_above": 80},
    ]),
    "top_stats": ("Stats along the top (ink style)", [
        {**_INK, "label_color": "#6b6b70", "type": "bar", "metric": "cpu_load", "x": 0.046, "y": 0.06, "anchor": "lt",
         "size": 0.035, "width": 0.425, "uppercase": True, "bold": False},
        {**_INK, "label_color": "#6b6b70", "type": "bar", "metric": "gpu_load", "x": 0.046, "y": 0.18, "anchor": "lt",
         "size": 0.035, "width": 0.425, "uppercase": True, "bold": False},
        {**_INK, "label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "cpu_temp", "label": "CPU temp",
         "x": 0.76, "y": 0.05, "anchor": "mt", "size": 0.11, "label_size": 0.32, "uppercase": True, "warn_above": 85},
        {**_INK, "label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "gpu_temp", "label": "GPU temp",
         "x": 0.76, "y": 0.25, "anchor": "mt", "size": 0.11, "label_size": 0.32, "uppercase": True, "warn_above": 80},
        {**_INK, "label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "cpu_freq", "label": "CPU clock",
         "x": 0.046, "y": 0.31, "anchor": "lt", "size": 0.09, "label_size": 0.36, "uppercase": True},
    ]),
    "corner_clock": ("Small gauges and a clock", [
        {"type": "clock", "style": "digital", "format": "%H:%M", "x": 0.5, "y": 0.08, "anchor": "mt", "size": 0.16, "shadow": True},
        {"type": "clock", "style": "digital", "format": "%a %d %b", "x": 0.5, "y": 0.27, "anchor": "mt", "size": 0.055,
         "bold": False, "color": "#aab4c3", "shadow": True},
        {"type": "gauge", "style": "tile", "metric": "cpu_temp", "x": 0.27, "y": 0.68, "anchor": "mm", "size": 0.40, "shadow": True},
        {"type": "gauge", "style": "tile", "metric": "gpu_temp", "x": 0.73, "y": 0.68, "anchor": "mm", "size": 0.40, "shadow": True},
    ]),
}


def preset_modules(name: str) -> list[dict] | None:
    import copy

    return copy.deepcopy(PRESETS[name][1])


# A sensible size for a freshly added module of each type
NEW_MODULE = {
    "gauge": {"type": "gauge", "style": "tile", "size": 0.36},
    "value": {"type": "value", "style": "stack", "size": 0.10},
    "bar": {"type": "bar", "metric": "cpu_load", "size": 0.04, "width": 0.42},
    "clock": {"type": "clock", "style": "digital", "size": 0.14},
    "text": {"type": "text", "text": "Hello", "size": 0.08},
    "line": {"type": "line", "style": "h", "size": 0.6},
}


def modules_for(size: tuple[int, int], spec: dict) -> list[dict]:
    mods = spec.get("modules")
    if not isinstance(mods, list):
        mods = default_modules(size, spec)
    return [normalize_module(m) for m in mods]


def render_overlay(size: tuple[int, int], spec: dict, values: dict, now: _dt.datetime | None = None,
                   ground: Image.Image | None = None) -> tuple[Image.Image, list[tuple[int, int, int, int]]]:
    """Draw every module on a transparent canvas.  Returns the canvas and each module's box.

    ``ground`` is the background the canvas will be laid over (already dimmed,
    see dimmed()); automatic track colours follow its brightness under each
    module.  Without it they follow the spec's solid background colour."""
    ctx = _Ctx(size, spec, values or {}, now or _dt.datetime.now(), ground)
    img = Image.new("RGBA", size, (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    boxes = []
    for m in modules_for(size, spec):
        m["_family"] = m["font"] or ctx.font
        try:
            bw, bh, ops = _DRAW[m["type"]](m, ctx)
            ox, oy = place(m, bw, bh, size)
            for op in ops:
                op(d, ox, oy)
            boxes.append((ox, oy, ox + bw, oy + bh))
        except Exception as exc:  # noqa: BLE001 - one bad module must not blank the screen
            log.warning("LCD module %s: %s", m.get("type"), exc)
            boxes.append((0, 0, 0, 0))
    return img, boxes


def dimmed(background: Image.Image, dim: float = 0.0) -> Image.Image:
    """The background as it shows on the screen: darkened by ``dim`` percent."""
    bg = background.convert("RGB")
    if dim > 0:
        k = max(0.0, min(1.0, 1 - dim / 100))
        bg = bg.point(lambda c: int(c * k))
    return bg


def compose(background: Image.Image, overlay: Image.Image, dim: float = 0.0) -> Image.Image:
    out = dimmed(background, dim).convert("RGBA")
    out.alpha_composite(overlay)
    return out.convert("RGB")


def background_kind(path: str) -> str:
    """'' (solid colour), 'image', 'gif' or 'video' for a bg_path."""
    if not path:
        return ""
    ext = os.path.splitext(path)[1].lower()
    if ext == ".gif":
        return "gif"
    if ext in VIDEO_EXTS:
        return "video"
    return "image"


def overlay_key(spec: dict, size, values: dict, now: _dt.datetime) -> tuple:
    """Changes whenever the overlay would look different (sensor values, clock)."""
    mods = modules_for(size, spec)
    vals = tuple(sorted((m["metric"], None if values.get(m["metric"]) is None else round(values[m["metric"]]))
                        for m in mods if m["type"] in ("gauge", "value", "bar")))
    clocks = []
    for m in mods:
        if m["type"] == "clock":
            if m["style"] == "analog":
                clocks.append(now.strftime("%H%M%S"))
            else:
                try:
                    clocks.append(now.strftime(m["format"]))
                except ValueError:
                    clocks.append(now.strftime("%H:%M"))
    return vals, tuple(clocks)


def has_clock(spec: dict, size) -> bool:
    return any(m["type"] == "clock" for m in modules_for(size, spec))


def seconds_to_next_tick() -> float:
    return 1.0 - (time.time() % 1.0) + 0.02
