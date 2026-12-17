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

from . import layout
from .effects import parse_color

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


# Font families the LCD can use.  "" is the default sans-serif (DejaVu Sans on
# NixOS).  Any other value is looked up as a fontconfig family name.
FONT_FAMILIES = {
    "": "Default (sans)",
    "jetbrains": "JetBrains Mono Nerd Font",
}
# family key -> (file name pattern, fontconfig family name)
_FONT_FILES = {
    "jetbrains": ("JetBrainsMonoNerdFont-{style}.ttf", "JetBrainsMono Nerd Font"),
}
_STYLE = {(False, False): "Regular", (True, False): "Bold", (False, True): "Italic", (True, True): "BoldItalic"}
_DEJAVU = {(False, False): "DejaVuSans.ttf", (True, False): "DejaVuSans-Bold.ttf",
           (False, True): "DejaVuSans-Oblique.ttf", (True, True): "DejaVuSans-BoldOblique.ttf"}


@lru_cache(maxsize=128)
def font(size: int, bold: bool = False, italic: bool = False, family: str = "") -> ImageFont.FreeTypeFont:
    path = _font_path(bool(bold), bool(italic), family or "")
    if path:
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            pass
    return ImageFont.load_default(size=size)


def _fc_match(pattern: str, want_family: str | None = None) -> str | None:
    if not shutil.which("fc-match"):
        return None
    try:
        out = subprocess.run(["fc-match", "-f", "%{file}\n%{family}", pattern],
                             capture_output=True, text=True, timeout=3).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    path, _, fam = out.partition("\n")
    if not path or not os.path.exists(path):
        return None
    if want_family and want_family.lower().replace(" ", "") not in fam.lower().replace(" ", ""):
        return None  # fontconfig fell back to some other family
    return path


def _font_dirs() -> list[str]:
    dirs = [d for d in os.environ.get("LCONNECT_FONT_DIRS", "").split(os.pathsep) if d]
    return dirs + [os.path.expanduser("~/.local/share/fonts"), os.path.expanduser("~/.fonts"),
                   "/usr/share/fonts", "/usr/local/share/fonts", "/run/current-system/sw/share/X11/fonts"]


def _find_file(name: str) -> str | None:
    for base in _font_dirs():
        if not os.path.isdir(base):
            continue
        direct = os.path.join(base, name)
        if os.path.exists(direct):
            return direct
        for root, _dirs, files in os.walk(base, followlinks=True):
            if name in files:
                return os.path.join(root, name)
    return None


@lru_cache(maxsize=32)
def _font_path(bold: bool, italic: bool, family: str = "") -> str | None:
    if family not in ("", "sans", "default"):
        pattern, fc_name = _FONT_FILES.get(family, (None, family))
        path = _find_file(pattern.format(style=_STYLE[bold, italic])) if pattern else None
        if not path:
            style = " ".join(w for w, on in (("Bold", bold), ("Italic", italic)) if on) or "Regular"
            path = _fc_match(f"{fc_name}:style={style}", fc_name)
        if path:
            return path
        log.warning("LCD font %r not found, using the default font", family)
    suffix = ("_BOLD" if bold else "") + ("_ITALIC" if italic else "")
    env = os.environ.get("LCONNECT_FONT" + suffix)
    if env and os.path.exists(env):
        return env
    path = _fc_match("sans-serif" + (":bold" if bold else "") + (":italic" if italic else ""))
    if path:
        return path
    for d in ("/usr/share/fonts/truetype/dejavu", "/usr/share/fonts/TTF", "/usr/share/fonts/dejavu"):
        cand = os.path.join(d, _DEJAVU[bold, italic])
        if os.path.exists(cand):
            return cand
    if italic:  # no italic face: upright is better than the bitmap fallback
        return _font_path(bold, False, "")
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


def render_dashboard(size: tuple[int, int], spec: dict, values: dict[str, float | None],
                     now: _dt.datetime | None = None, background: Image.Image | None = None) -> Image.Image:
    """Sensor dashboard: the spec's modules (see layout.py) over ``background``
    or, without one, the spec's solid background colour.

    A spec without ``modules`` gets the classic layout built from ``metrics``.
    """
    dim = 0.0
    if background is None:
        background = Image.new("RGB", size, parse_color(spec.get("background") or "#05070c"))
    else:
        dim = float(spec.get("bg_dim") or 0)
    ground = layout.dimmed(background, dim)
    overlay, _ = layout.render_overlay(size, spec, values, now, ground)
    return layout.compose(ground, overlay)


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


def _text_center(draw, xy, text, fnt, fill) -> None:
    draw.text(xy, text, font=fnt, fill=fill, anchor="mm")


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
    """Screen mode "sensors": modules over a solid colour, an image, a GIF or a video.

    The module layer is redrawn only when a value or the clock text changes,
    then laid over every background frame.
    """

    def __init__(self, size, spec) -> None:
        self.size, self.spec = size, spec
        self.bg_color = parse_color(spec.get("background") or "#05070c")
        path = os.path.expanduser(spec.get("bg_path") or "")
        self.kind = layout.background_kind(path)
        self.dim = float(spec.get("bg_dim") or 0) if self.kind else 0.0
        self.bg: Source | None = None
        if self.kind == "image":
            self.bg = StaticSource(fit(Image.open(path), size, self.bg_color))
        elif self.kind == "gif":
            self.bg = GifSource(path, size)
        elif self.kind == "video":
            self.bg = VideoSource(path, size, int(spec.get("fps", 24)))
        self.plain = Image.new("RGB", size, self.bg_color)
        self.clock = layout.has_clock(spec, size)
        self._key = None
        self._overlay: Image.Image | None = None
        # what automatic track colours are matched against: the picture, or the
        # first frame of a GIF or video (so the colours don't flicker with it)
        self.ground: Image.Image | None = None
        if self.kind == "image":
            self.ground = layout.dimmed(self.bg.img, self.dim)

    def overlay(self, values, now=None) -> Image.Image:
        now = now or _dt.datetime.now()
        key = layout.overlay_key(self.spec, self.size, values, now)
        if key != self._key or self._overlay is None:
            self._overlay, _ = layout.render_overlay(self.size, self.spec, values, now, self.ground)
            self._key = key
        return self._overlay

    def next(self, values):
        idle = layout.seconds_to_next_tick() if self.clock else 1.0
        if self.bg is None:
            bg, delay = self.plain, idle
        else:
            bg, delay = self.bg.next(values)
            if self.kind == "image":
                delay = idle
            if self.ground is None:
                self.ground = layout.dimmed(bg, self.dim)
                self._overlay = None
        return layout.compose(bg, self.overlay(values), self.dim), min(delay, 1.0)

    def close(self) -> None:
        if self.bg:
            self.bg.close()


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
