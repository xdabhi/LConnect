"""LCD content: sensor dashboards, clock, still images, GIFs and video.

Everything is drawn on a *logical* canvas in the orientation the user sees
and rotated to the panel's native orientation at the end.
"""

from __future__ import annotations

import datetime as _dt
import logging
import math
import os
import shutil
import subprocess
import time
from functools import lru_cache

from PIL import Image, ImageDraw, ImageFont, ImageOps, ImageSequence

from .effects import parse_color
from .sensors import METRICS

log = logging.getLogger(__name__)

MODES = {
    "sensors": "Sensor dashboard",
    "clock": "Clock",
    "image": "Image",
    "gif": "Animated GIF",
    "video": "Video (needs ffmpeg)",
    "text": "Text",
    "off": "Off (black)",
}


@lru_cache(maxsize=64)
def font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont:
    path = _font_path(bold)
    if path:
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            pass
    return ImageFont.load_default(size=size)


@lru_cache(maxsize=4)
def _font_path(bold: bool) -> str | None:
    env = os.environ.get("LCONNECT_FONT_BOLD" if bold else "LCONNECT_FONT")
    if env and os.path.exists(env):
        return env
    if shutil.which("fc-match"):
        pattern = "sans-serif:bold" if bold else "sans-serif"
        try:
            out = subprocess.run(["fc-match", "-f", "%{file}", pattern], capture_output=True, text=True, timeout=3).stdout
            if out and os.path.exists(out):
                return out
        except (OSError, subprocess.SubprocessError):
            pass
    for cand in (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf" if bold else "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf" if bold else "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ):
        if os.path.exists(cand):
            return cand
    return None


def logical_size(native: tuple[int, int], rotation: int) -> tuple[int, int]:
    w, h = native
    return (h, w) if rotation in (90, 270) else (w, h)


def to_native(img: Image.Image, rotation: int) -> Image.Image:
    """Rotate a logical-orientation image back to the panel's native orientation."""
    if rotation == 90:
        return img.transpose(Image.ROTATE_90)
    if rotation == 180:
        return img.transpose(Image.ROTATE_180)
    if rotation == 270:
        return img.transpose(Image.ROTATE_270)
    return img


def fit(img: Image.Image, size: tuple[int, int], bg=(0, 0, 0)) -> Image.Image:
    """Scale to cover the screen (crop overflow), keeping aspect ratio."""
    img = ImageOps.exif_transpose(img).convert("RGBA")
    out = ImageOps.fit(img, size, Image.LANCZOS)
    canvas = Image.new("RGB", size, bg)
    canvas.paste(out, (0, 0), out)
    return canvas


def _fmt(metric: str, value: float | None) -> tuple[str, str, str]:
    label, unit = METRICS.get(metric, (metric.split("/")[-1], "°C" if metric.startswith("hwmon:") else ""))
    if value is None:
        return label, "--", unit
    if unit in ("RPM", "MHz"):
        return label, f"{value:.0f}", unit
    return label, f"{value:.0f}", unit


def _gauge_fraction(metric: str, value: float | None) -> float:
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
    return 0.0


def _arc(draw: ImageDraw.ImageDraw, box, frac: float, width: int, accent, track) -> None:
    start, sweep = 135, 270
    draw.arc(box, start, start + sweep, fill=track, width=width)
    frac = max(0.0, min(1.0, frac))
    if frac > 0:
        draw.arc(box, start, start + sweep * frac, fill=accent, width=width)


def _text_center(draw, xy, text, fnt, fill) -> None:
    draw.text(xy, text, font=fnt, fill=fill, anchor="mm")


def render_dashboard(size: tuple[int, int], spec: dict, values: dict[str, float | None]) -> Image.Image:
    w, h = size
    bg = parse_color(spec.get("background") or "#05070c")
    accent = parse_color(spec.get("accent") or "#00d1ff")
    track = tuple(int(c * 0.25 + b * 0.75) for c, b in zip(accent, (40, 44, 52)))
    metrics = [m for m in spec.get("metrics") or ["cpu_temp"]][:6]
    img = Image.new("RGB", size, bg)
    d = ImageDraw.Draw(img)
    if w <= h * 1.4:  # round / square panel: one hero gauge + small readouts
        m0 = metrics[0]
        pad = int(w * 0.07)
        _arc(d, (pad, pad, w - pad, h - pad), _gauge_fraction(m0, values.get(m0)), int(w * 0.045), accent, track)
        label, val, unit = _fmt(m0, values.get(m0))
        _text_center(d, (w / 2, h * 0.30), label.upper(), font(int(h * 0.06), True), (170, 180, 195))
        _text_center(d, (w / 2, h * 0.47), val, font(int(h * 0.24), True), (255, 255, 255))
        _text_center(d, (w / 2, h * 0.62), unit, font(int(h * 0.06)), accent)
        rest = metrics[1:4]
        if rest:
            slot = (w * 0.56) / len(rest)
            x0 = w * 0.22
            for i, m in enumerate(rest):
                label, val, unit = _fmt(m, values.get(m))
                cx = x0 + slot * (i + 0.5)
                _text_center(d, (cx, h * 0.72), f"{val}{'' if unit in ('RPM', 'MHz') else unit}", font(int(h * 0.055), True), (235, 238, 245))
                _text_center(d, (cx, h * 0.78), label, font(int(h * 0.035)), (140, 150, 165))
    else:  # wide panel: a row of gauge tiles plus a clock
        n = max(1, min(5, len(metrics)))
        clock_w = int(w * 0.18)
        tile_w = (w - clock_w) / n
        gsize = min(int(tile_w * 0.8), int(h * 0.78))
        for i, m in enumerate(metrics[:n]):
            cx = tile_w * (i + 0.5)
            cy = h / 2
            box = (cx - gsize / 2, cy - gsize / 2, cx + gsize / 2, cy + gsize / 2)
            _arc(d, box, _gauge_fraction(m, values.get(m)), max(8, gsize // 14), accent, track)
            label, val, unit = _fmt(m, values.get(m))
            _text_center(d, (cx, cy - gsize * 0.02), val, font(int(gsize * 0.30), True), (255, 255, 255))
            _text_center(d, (cx, cy + gsize * 0.20), unit, font(int(gsize * 0.09)), accent)
            _text_center(d, (cx, cy + gsize * 0.43), label.upper(), font(int(gsize * 0.08), True), (170, 180, 195))
        now = _dt.datetime.now()
        cx = w - clock_w / 2
        d.line([(w - clock_w, h * 0.2), (w - clock_w, h * 0.8)], fill=track, width=3)
        _text_center(d, (cx, h * 0.45), now.strftime("%H:%M"), font(int(h * 0.20), True), (255, 255, 255))
        _text_center(d, (cx, h * 0.62), now.strftime("%a %d %b"), font(int(h * 0.07)), (170, 180, 195))
    return img


def render_clock(size: tuple[int, int], spec: dict) -> Image.Image:
    w, h = size
    bg = parse_color(spec.get("background") or "#05070c")
    accent = parse_color(spec.get("accent") or "#00d1ff")
    img = Image.new("RGB", size, bg)
    d = ImageDraw.Draw(img)
    now = _dt.datetime.now()
    if w <= h * 1.4:
        r = min(w, h) * 0.42
        cx, cy = w / 2, h / 2
        for i in range(60):
            a = math.radians(i * 6 - 90)
            inner = r * (0.88 if i % 5 else 0.80)
            d.line([(cx + inner * math.cos(a), cy + inner * math.sin(a)), (cx + r * math.cos(a), cy + r * math.sin(a))],
                   fill=accent if i % 5 == 0 else (90, 95, 110), width=4 if i % 5 == 0 else 2)
        for frac, length, width, col in (
            ((now.hour % 12 + now.minute / 60) / 12, 0.5, 10, (255, 255, 255)),
            ((now.minute + now.second / 60) / 60, 0.72, 7, (255, 255, 255)),
            (now.second / 60, 0.78, 3, accent),
        ):
            a = math.radians(frac * 360 - 90)
            d.line([(cx, cy), (cx + r * length * math.cos(a), cy + r * length * math.sin(a))], fill=col, width=width)
        d.ellipse((cx - 9, cy - 9, cx + 9, cy + 9), fill=accent)
    else:
        _text_center(d, (w / 2, h * 0.45), now.strftime("%H:%M:%S"), font(int(h * 0.42), True), (255, 255, 255))
        _text_center(d, (w / 2, h * 0.82), now.strftime("%A, %d %B %Y"), font(int(h * 0.10)), accent)
    return img


def render_text(size: tuple[int, int], spec: dict) -> Image.Image:
    w, h = size
    img = Image.new("RGB", size, parse_color(spec.get("background") or "#05070c"))
    d = ImageDraw.Draw(img)
    text = spec.get("text") or "LConnect"
    fs = int(h * 0.3)
    while fs > 10 and d.textlength(text, font=font(fs, True)) > w * 0.9:
        fs -= 4
    _text_center(d, (w / 2, h / 2), text, font(fs, True), parse_color(spec.get("accent") or "#ffffff"))
    return img


class Source:
    """Produces (logical image, seconds until next frame)."""

    def next(self, values: dict) -> tuple[Image.Image, float]:
        raise NotImplementedError

    def close(self) -> None:
        pass


class StaticSource(Source):
    def __init__(self, img: Image.Image) -> None:
        self.img = img

    def next(self, values):
        return self.img, 5.0


class DashboardSource(Source):
    def __init__(self, size, spec) -> None:
        self.size, self.spec = size, spec

    def next(self, values):
        return render_dashboard(self.size, self.spec, values), 1.0


class ClockSource(Source):
    def __init__(self, size, spec) -> None:
        self.size, self.spec = size, spec

    def next(self, values):
        return render_clock(self.size, self.spec), 1.0 - (time.time() % 1.0) + 0.02


class GifSource(Source):
    def __init__(self, path: str, size) -> None:
        src = Image.open(path)
        self.frames: list[tuple[Image.Image, float]] = []
        for fr in ImageSequence.Iterator(src):
            dur = max(0.02, (fr.info.get("duration") or 100) / 1000)
            self.frames.append((fit(fr.copy(), size), dur))
            if len(self.frames) >= 600:
                break
        self.i = 0

    def next(self, values):
        img, dur = self.frames[self.i % len(self.frames)]
        self.i += 1
        return img, dur


class VideoSource(Source):
    def __init__(self, path: str, size, fps: int) -> None:
        if not shutil.which("ffmpeg"):
            raise RuntimeError("ffmpeg is not installed; video playback needs it")
        self.path, self.size, self.fps = path, size, max(1, min(60, fps))
        self.proc: subprocess.Popen | None = None
        self.frame_bytes = size[0] * size[1] * 3

    def _start(self) -> None:
        w, h = self.size
        vf = f"fps={self.fps},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"
        self.proc = subprocess.Popen(
            ["ffmpeg", "-loglevel", "error", "-nostdin", "-i", self.path, "-vf", vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
            stdout=subprocess.PIPE,
        )

    def next(self, values):
        for _ in range(2):
            if self.proc is None:
                self._start()
            data = self.proc.stdout.read(self.frame_bytes)
            if len(data) == self.frame_bytes:
                return Image.frombytes("RGB", self.size, data), 1.0 / self.fps
            self.close()  # end of file: loop
        raise RuntimeError(f"cannot decode video {self.path}")

    def close(self) -> None:
        if self.proc:
            self.proc.kill()
            self.proc.wait()
            self.proc = None


def make_source(spec: dict, size: tuple[int, int]) -> Source:
    mode = spec.get("mode", "sensors")
    path = os.path.expanduser(spec.get("path") or "")
    bg = parse_color(spec.get("background") or "#000000")
    if mode == "sensors":
        return DashboardSource(size, spec)
    if mode == "clock":
        return ClockSource(size, spec)
    if mode == "text":
        return StaticSource(render_text(size, spec))
    if mode == "image" and path:
        return StaticSource(fit(Image.open(path), size, bg))
    if mode == "gif" and path:
        return GifSource(path, size)
    if mode == "video" and path:
        return VideoSource(path, size, int(spec.get("fps", 24)))
    return StaticSource(Image.new("RGB", size, (0, 0, 0)))
