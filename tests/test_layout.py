"""LCD module layouts (layout.py) and the sensors dashboard built on them."""

import datetime as dt
import json
import math

from PIL import Image, ImageChops, ImageDraw

from lconnect import config, layout, render
from lconnect.effects import parse_color
from lconnect.layout import gauge_fraction, metric_text, track_color

VALUES = {"cpu_temp": 58, "gpu_temp": 46, "coolant_temp": 31, "cpu_load": 42, "gpu_load": 38, "cpu_freq": 5512}
NOW = dt.datetime(2026, 12, 16, 21, 45, 30)


def _classic_reference(size, spec, values):
    """The square-panel dashboard as drawn before layouts existed (copied from render.py),
    with the gauge ring at its new thickness."""
    w, h = size
    bg = parse_color(spec.get("background") or "#05070c")
    accent = parse_color(spec.get("accent") or "#00d1ff")
    track = track_color(accent)
    metrics = list(spec.get("metrics") or ["cpu_temp"])[:6]
    img = Image.new("RGB", size, bg)
    d = ImageDraw.Draw(img)
    m0 = metrics[0]
    pad = int(w * 0.07)
    box = (pad, pad, w - pad, h - pad)
    ring = round((w - 2 * pad) * 0.07)  # was int(w * 0.045); thickened to match L-Connect 3
    d.arc(box, 135, 405, fill=track, width=ring)
    frac = max(0.0, min(1.0, gauge_fraction(m0, values.get(m0))))
    d.arc(box, 135, 135 + 270 * frac, fill=accent, width=ring)
    label, val, unit = metric_text(m0, values.get(m0))
    d.text((w / 2, h * 0.30), label.upper(), font=render.font(int(h * 0.06), True), fill=(170, 180, 195), anchor="mm")
    d.text((w / 2, h * 0.47), val, font=render.font(int(h * 0.24), True), fill=(255, 255, 255), anchor="mm")
    d.text((w / 2, h * 0.62), unit, font=render.font(int(h * 0.06)), fill=accent, anchor="mm")
    rest = metrics[1:4]
    for i, m in enumerate(rest):
        label, val, unit = metric_text(m, values.get(m))
        cx = w * 0.22 + (w * 0.56) / len(rest) * (i + 0.5)
        d.text((cx, h * 0.72), f"{val}{'' if unit in ('RPM', 'MHz') else unit}", font=render.font(int(h * 0.055), True),
               fill=(235, 238, 245), anchor="mm")
        d.text((cx, h * 0.78), label, font=render.font(int(h * 0.035)), fill=(140, 150, 165), anchor="mm")
    return img


def _differing(a, b, threshold=60):
    diff = ImageChops.difference(a.convert("RGB"), b.convert("RGB")).convert("L")
    return sum(1 for p in diff.tobytes() if p > threshold)


def test_old_configs_keep_the_classic_look():
    spec = {"metrics": ["cpu_temp", "gpu_temp", "coolant_temp", "cpu_load"]}
    assert config.screen_for({}, "x")["modules"] is None
    new = render.render_dashboard((480, 480), spec, VALUES, NOW)
    old = _classic_reference((480, 480), spec, VALUES)
    # only anti-aliasing at the edges of the ring and glyphs differs
    assert _differing(new, old) < 480 * 480 * 0.015


def test_default_modules_cover_wide_panels_too():
    mods = layout.default_modules((1920, 480), {"metrics": ["cpu_temp", "gpu_temp", "cpu_load"]})
    kinds = [m["type"] for m in mods]
    assert kinds.count("gauge") == 3 and kinds.count("clock") == 2 and "line" in kinds
    img = render.render_dashboard((1920, 480), {"metrics": ["cpu_temp"]}, VALUES, NOW)
    assert img.size == (1920, 480)


def test_anchor_placement():
    spec = {"modules": [{"type": "text", "text": "Hi", "x": 0.25, "y": 0.75, "anchor": a, "size": 0.1}
                        for a in layout.ANCHORS]}
    _, boxes = layout.render_overlay((480, 480), spec, {}, NOW)
    for m, (x0, y0, x1, y1) in zip(spec["modules"], boxes):
        ax, ay = m["anchor"]
        px = {"l": x0, "m": (x0 + x1) / 2, "r": x1}[ax]
        py = {"t": y0, "m": (y0 + y1) / 2, "b": y1}[ay]
        assert abs(px - 120) <= 1 and abs(py - 360) <= 1, (m["anchor"], (x0, y0, x1, y1))
        mm = layout.normalize_module(m)
        fx, fy = layout.anchor_point(mm, (x0, y0, x1, y1), (480, 480))
        assert abs(fx - 0.25) < 0.004 and abs(fy - 0.75) < 0.004


def test_modules_draw_where_placed():
    spec = {"background": "#000000", "modules": [
        {"type": "gauge", "metric": "cpu_temp", "x": 0.0, "y": 0.0, "anchor": "lt", "size": 0.3},
        {"type": "bar", "metric": "cpu_load", "x": 1.0, "y": 1.0, "anchor": "rb", "size": 0.04, "width": 0.4},
    ]}
    img = render.render_dashboard((480, 480), spec, VALUES, NOW)
    _, boxes = layout.render_overlay((480, 480), spec, VALUES, NOW)
    assert boxes[0][:2] == (0, 0) and boxes[0][2] == boxes[0][3] == 144
    assert boxes[1][2] == 480 and boxes[1][3] == 480 and boxes[1][2] - boxes[1][0] == 192
    # something is drawn in each box and nothing in the empty middle-right
    assert img.crop(boxes[0]).getbbox() and img.crop(boxes[1]).getbbox()
    assert img.crop((300, 100, 470, 250)).getbbox() is None


def test_every_type_and_style_renders():
    mods = []
    for t, styles in layout.STYLES.items():
        for st in styles:
            mods.append({"type": t, "style": st, "metric": "gpu_temp", "shadow": True, "text": "a\nb",
                         "warn_above": 40, "x": 0.5, "y": 0.5})
    img, boxes = layout.render_overlay((480, 480), {"modules": mods}, VALUES, NOW)
    assert len(boxes) == len(mods) and all(b[2] > b[0] and b[3] > b[1] for b in boxes)
    # a value over warn_above turns warn_color
    warn = {"modules": [{"type": "value", "metric": "gpu_temp", "warn_above": 40, "warn_color": "#ff0000",
                         "show_label": False, "show_unit": False, "size": 0.3}]}
    hot = render.render_dashboard((480, 480), {**warn, "background": "#000000"}, {"gpu_temp": 90}, NOW)
    assert (255, 0, 0) in {px for _, px in hot.getcolors(480 * 480)}
    cool = render.render_dashboard((480, 480), {**warn, "background": "#000000"}, {"gpu_temp": 30}, NOW)
    assert (255, 0, 0) not in {px for _, px in cool.getcolors(480 * 480)}


def test_bad_modules_do_not_crash():
    spec = {"modules": [{"type": "nope"}, {"x": "left", "y": None, "size": -3, "anchor": "zz", "style": 7},
                        {"type": "clock", "format": 5}, "junk", {"type": "value", "metric": "hwmon:k10temp/Tctl"}]}
    img, boxes = layout.render_overlay((480, 480), spec, {"hwmon:k10temp/Tctl": 61.2}, NOW)
    assert img.size == (480, 480) and len(boxes) == 5


def test_presets_and_json_roundtrip(tmp_path):
    for key in layout.PRESETS:
        mods = layout.preset_modules(key)
        spec = {"modules": mods}
        cfg = {"screens": {"lcd": spec}}
        path = tmp_path / "c.json"
        config.save(cfg, path)
        back = config.screen_for(config.load(path), "lcd")
        assert back["modules"] == mods
        assert render.render_dashboard((480, 480), back, VALUES, NOW).size == (480, 480)
        json.dumps(mods)


def test_overlay_cached_between_frames(monkeypatch):
    spec = {"mode": "sensors", "modules": layout.preset_modules("ink_panels")}
    src = render.make_source(spec, (480, 480))
    calls = []
    real = layout.render_overlay
    monkeypatch.setattr(layout, "render_overlay", lambda *a, **k: calls.append(1) or real(*a, **k))
    src.overlay(VALUES, NOW)
    src.overlay(VALUES, NOW)
    assert len(calls) == 1
    src.overlay({**VALUES, "cpu_temp": 70}, NOW)
    assert len(calls) == 2


def test_image_and_gif_backgrounds(tmp_path):
    red = tmp_path / "bg.png"
    Image.new("RGB", (100, 100), (200, 0, 0)).save(red)
    spec = {"mode": "sensors", "bg_path": str(red), "bg_dim": 50, "modules": []}
    img, delay = render.make_source(spec, (480, 480)).next(VALUES)
    assert img.getpixel((10, 10)) == (100, 0, 0) and delay <= 1.0
    gif = tmp_path / "bg.gif"
    frames = [Image.new("RGB", (60, 60), c) for c in ((0, 0, 255), (0, 255, 0))]
    frames[0].save(gif, save_all=True, append_images=frames[1:], duration=50, loop=0)
    src = render.make_source({**spec, "bg_path": str(gif), "bg_dim": 0}, (480, 480))
    a, d1 = src.next(VALUES)
    b, _ = src.next(VALUES)
    assert a.getpixel((5, 5)) != b.getpixel((5, 5)) and math.isclose(d1, 0.05)


def test_clock_layout_ticks_every_second():
    src = render.make_source({"mode": "sensors", "modules": [{"type": "clock"}]}, (480, 480))
    _, delay = src.next({})
    assert 0 < delay <= 1.03


def test_other_screen_modes_still_render():
    for spec in ({"mode": "clock", "clock_style": "digital"}, {"mode": "clock", "clock_style": "analog"},
                 {"mode": "text", "text": "Hello"}):
        img, _ = render.make_source(spec, (480, 480)).next({})
        assert img.size == (480, 480) and img.getbbox()


def test_cli_layout_argument(tmp_path):
    import pytest

    from lconnect import cli

    assert cli._read_layout("classic") is None
    assert cli._read_layout("top_stats") == layout.preset_modules("top_stats")
    f = tmp_path / "l.json"
    f.write_text(json.dumps({"modules": [{"type": "clock"}]}))
    assert cli._read_layout(str(f)) == [{"type": "clock"}]
    f.write_text('"oops"')
    with pytest.raises(SystemExit):
        cli._read_layout(str(f))
    with pytest.raises(SystemExit):
        cli._read_layout(str(tmp_path / "missing.json"))


def test_italic_and_font_family_pick_the_right_face(monkeypatch, tmp_path):
    from lconnect.render import _font_path, font

    for f in (_font_path, font):
        f.cache_clear()
    # fake font files: the face is told apart by its file name
    src = render._font_path(False, False, "")
    if not src:
        import pytest

        pytest.skip("no TrueType font on this machine")
    for style in ("Regular", "Bold", "Italic", "BoldItalic"):
        (tmp_path / f"JetBrainsMonoNerdFont-{style}.ttf").write_bytes(open(src, "rb").read())
    monkeypatch.setenv("LCONNECT_FONT_DIRS", str(tmp_path))
    _font_path.cache_clear()
    assert _font_path(True, True, "jetbrains").endswith("JetBrainsMonoNerdFont-BoldItalic.ttf")
    assert _font_path(False, True, "jetbrains").endswith("JetBrainsMonoNerdFont-Italic.ttf")
    # the layout's font reaches the modules unless a module picks its own
    seen = []
    real = render.font
    monkeypatch.setattr(render, "font", lambda *a: seen.append(a) or real(*a))
    spec = {"font": "jetbrains", "modules": [
        {"type": "text", "text": "a", "italic": True},
        {"type": "text", "text": "b", "font": "sans", "bold": False}]}
    layout.render_overlay((480, 480), spec, {}, NOW)
    assert seen[0][1:] == (True, True, "jetbrains") and seen[1][1:] == (False, False, "sans")
    # an unknown family falls back to the default font instead of failing
    monkeypatch.setattr(render, "_fc_match", lambda *a, **k: None)
    _font_path.cache_clear()
    assert _font_path(False, False, "No Such Font") == _font_path(False, False, "")
    _font_path.cache_clear()


def test_gauge_ring_thickness():
    def ring_px(mod):
        spec = {"background": "#000000", "accent": "#ff0000", "modules": [
            {"type": "gauge", "metric": "cpu_load", "x": 0, "y": 0, "anchor": "lt", "size": 0.5,
             "show_label": False, "show_unit": False, "color": "#000000", **mod}]}
        img = render.render_dashboard((480, 480), spec, {"cpu_load": 100}, NOW)
        # count red pixels down the left edge of the ring, through its middle row
        return sum(1 for x in range(0, 120) if img.getpixel((x, 120))[0] > 128)

    assert ring_px({"style": "tile"}) == round(240 * 0.105)
    assert ring_px({"style": "hero"}) == round(240 * 0.07)
    assert ring_px({"ring": 0.2}) == 48
    assert layout.normalize_module({"ring": "x"})["ring"] == 0.07


def test_ring_edges_are_smooth():
    # anti-aliased rings have half-transparent pixels along their edges
    spec = {"modules": [{"type": "gauge", "style": "tile", "metric": "cpu_temp", "x": 0.5, "y": 0.5,
                         "size": 0.5, "show_label": False, "show_unit": False}]}
    img, _ = layout.render_overlay((240, 240), spec, {"cpu_temp": 50})
    alphas = set(img.getchannel("A").tobytes())
    assert any(0 < a < 255 for a in alphas)


def test_smooth_shapes_partly_off_screen():
    spec = {"modules": [
        {"type": "gauge", "metric": "cpu_temp", "x": -0.1, "y": 1.05, "size": 0.6},
        {"type": "bar", "metric": "cpu_load", "x": 1.1, "y": -0.02, "width": 0.5},
        {"type": "clock", "style": "analog", "x": 0.0, "y": 0.0, "size": 0.4},
    ]}
    img, boxes = layout.render_overlay((240, 240), spec, {"cpu_temp": 70, "cpu_load": 40})
    assert img.size == (240, 240)
    assert img.getchannel("A").getbbox() is not None


def test_auto_track_follows_background():
    red = parse_color("#b3261e")
    dark = track_color(red)
    assert dark == track_color(red, (5, 7, 12))            # dark ground: the classic mix
    light = track_color(red, (235, 232, 225))
    assert layout.luma(light) > layout.luma(dark) + 80     # light ground: a light tint
    assert layout.luma(light) < layout.luma((235, 232, 225))  # still visible on it

    spec = {"accent": "#b3261e", "modules": [
        {"type": "bar", "metric": "cpu_load", "x": 0.1, "y": 0.5, "anchor": "lm", "width": 0.8, "size": 0.06,
         "show_label": False, "show_unit": False}]}
    paper = Image.new("RGB", (240, 240), (235, 232, 225))
    on_paper, _ = layout.render_overlay((240, 240), spec, {"cpu_load": 0}, ground=paper)
    on_dark, _ = layout.render_overlay((240, 240), spec, {"cpu_load": 0})
    x0, y0, x1, y1 = on_dark.getchannel("A").getbbox()
    mid = ((x0 + x1) // 2, y1 - 4)  # inside the bar, under the number
    assert layout.luma(on_paper.getpixel(mid)) > layout.luma(on_dark.getpixel(mid)) + 80

    spec["modules"][0]["track"] = "#112233"               # a chosen track colour wins
    fixed, _ = layout.render_overlay((240, 240), spec, {"cpu_load": 0}, ground=paper)
    assert fixed.getpixel(mid)[:3] == (0x11, 0x22, 0x33)


def test_dashboard_source_matches_track_to_picture(tmp_path):
    p = tmp_path / "paper.png"
    Image.new("RGB", (64, 64), (235, 232, 225)).save(p)
    spec = {"mode": "sensors", "accent": "#b3261e", "bg_path": str(p), "modules": [
        {"type": "bar", "metric": "cpu_load", "x": 0.1, "y": 0.5, "anchor": "lm", "width": 0.8, "size": 0.06,
         "show_label": False, "show_unit": False}]}
    src = render.make_source(spec, (240, 240))
    img, _ = src.next({"cpu_load": 0})
    src.close()
    ov, _ = layout.render_overlay((240, 240), spec, {"cpu_load": 0})
    x0, y0, x1, y1 = ov.getchannel("A").getbbox()
    px = img.getpixel(((x0 + x1) // 2, y1 - 4))
    assert 140 < layout.luma(px) < 225  # a light tint, not the dark maroon or the bare paper
