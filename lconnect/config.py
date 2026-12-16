"""Configuration file (JSON) shared by the daemon, CLI and GUI."""

from __future__ import annotations

import copy
import json
import os
import tempfile
from pathlib import Path

DEFAULT_CURVES = {
    "Silent": {"sensor": "cpu_temp", "points": [[30, 20], [50, 30], [65, 50], [80, 80], [90, 100]]},
    "Balanced": {"sensor": "cpu_temp", "points": [[30, 30], [50, 45], [65, 65], [78, 90], [85, 100]]},
    "Performance": {"sensor": "cpu_temp", "points": [[30, 50], [50, 65], [65, 85], [75, 100]]},
    "Coolant": {"sensor": "coolant_temp", "points": [[25, 30], [30, 45], [35, 70], [40, 100]]},
}

DEFAULT_CONFIG: dict = {
    "version": 1,
    # devices: which OpenRGB devices LConnect drives. None = take the list from
    # $LCONNECT_OPENRGB_DEVICES (the NixOS module sets it), else none at all.
    # Entries are "type:dram" (or "type:ram"), "openrgb:<name>" or an exact name.
    "openrgb": {"enabled": True, "host": "127.0.0.1", "port": 6742, "devices": None},
    "curves": DEFAULT_CURVES,
    # device id -> {"mode": "curve"|"fixed"|"hardware", "curve": str, "percent": int,
    #               "pump": {"mode", "curve", "percent"}}  (pump only on AIOs)
    "cooling": {},
    # device id -> effect spec (see effects.py); "*" applies to every device without its own entry
    "lighting": {"*": {"effect": "rainbow_wave", "colors": ["#ff0000"], "speed": 40, "brightness": 80}},
    # device id -> screen spec (see render.py)
    "screens": {},
    "sensors": {"cpu_temp": "auto", "gpu_temp": "auto"},
    # Pretty names chosen by the user
    "names": {},
    # wireless device id -> fan count, for devices that report the wrong count
    "wireless_fans": {},
    # Thermalright digital LED devices (MC-3 Digital RAM cooler): device id
    # (or "*") -> {"mode", "color", "brightness", "display", "circulate",
    # "interval", "unit", "model"}; see devices/thermalright.py
    "thermalright": {},
}

# "sensor": temperature that drives the curve for this group; "" uses the curve's own sensor.
DEFAULT_COOLING = {"mode": "curve", "curve": "Balanced", "percent": 50, "sensor": ""}
DEFAULT_PUMP = {"mode": "fixed", "curve": "Coolant", "percent": 80, "sensor": ""}
DEFAULT_SCREEN = {
    "mode": "sensors",
    "path": "",
    "brightness": 80,
    "rotation": None,  # None = model default
    "fps": 24,
    "metrics": ["cpu_temp", "gpu_temp", "coolant_temp", "cpu_load"],
    "accent": "#00d1ff",
    "background": "#05070c",
    "text": "",
    # Sensor dashboard layout (see layout.py): None = classic layout from
    # "metrics", else a list of modules with their own positions.
    "modules": None,
    # Optional image/GIF/video behind the modules, and how much to darken it (%)
    "bg_path": "",
    "bg_dim": 0,
    # Font for every module that doesn't pick its own ("" = default sans,
    # "jetbrains" = JetBrains Mono Nerd Font, or a fontconfig family name)
    "font": "",
}


def config_dir() -> Path:
    base = os.environ.get("XDG_CONFIG_HOME") or os.path.join(os.path.expanduser("~"), ".config")
    return Path(base) / "lconnect"


def config_path() -> Path:
    env = os.environ.get("LCONNECT_CONFIG")
    return Path(env) if env else config_dir() / "config.json"


def _merge(base: dict, override: dict) -> dict:
    out = copy.deepcopy(base)
    for k, v in override.items():
        if isinstance(v, dict) and isinstance(out.get(k), dict) and k not in ("cooling", "lighting", "screens", "curves", "names", "wireless_fans", "thermalright"):
            out[k] = _merge(out[k], v)
        else:
            out[k] = copy.deepcopy(v)
    return out


def load(path: Path | None = None) -> dict:
    path = path or config_path()
    try:
        with open(path, encoding="utf-8") as fh:
            data = json.load(fh)
    except FileNotFoundError:
        return copy.deepcopy(DEFAULT_CONFIG)
    return _merge(DEFAULT_CONFIG, data)


def save(cfg: dict, path: Path | None = None) -> None:
    path = path or config_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".config.", suffix=".json")
    with os.fdopen(fd, "w", encoding="utf-8") as fh:
        json.dump(cfg, fh, indent=2, sort_keys=True)
        fh.write("\n")
    os.replace(tmp, path)


def cooling_for(cfg: dict, dev_id: str) -> dict:
    return {**DEFAULT_COOLING, **cfg.get("cooling", {}).get(dev_id, {})}


def pump_for(cfg: dict, dev_id: str) -> dict:
    return {**DEFAULT_PUMP, **cfg.get("cooling", {}).get(dev_id, {}).get("pump", {})}


def lighting_for(cfg: dict, dev_id: str) -> dict | None:
    light = cfg.get("lighting", {})
    spec = light.get(dev_id, light.get("*"))
    return copy.deepcopy(spec) if spec else None


def openrgb_selectors(cfg: dict) -> list[str]:
    """OpenRGB devices LConnect may control (see DEFAULT_CONFIG["openrgb"]["devices"])."""
    devices = cfg.get("openrgb", {}).get("devices")
    if devices is None:
        env = os.environ.get("LCONNECT_OPENRGB_DEVICES", "").strip()
        if not env:
            return []
        try:
            parsed = json.loads(env)
        except ValueError:
            parsed = env.split(",")
        devices = parsed if isinstance(parsed, list) else [parsed]
    return [str(d).strip() for d in devices if str(d).strip()]


def screen_for(cfg: dict, dev_id: str) -> dict:
    return {**DEFAULT_SCREEN, **cfg.get("screens", {}).get(dev_id, {})}


def interpolate(points: list[list[float]], x: float) -> float:
    pts = sorted((float(a), float(b)) for a, b in points)
    if not pts:
        return 100.0
    if x <= pts[0][0]:
        return pts[0][1]
    if x >= pts[-1][0]:
        return pts[-1][1]
    for (x0, y0), (x1, y1) in zip(pts, pts[1:]):
        if x0 <= x <= x1:
            if x1 == x0:
                return y1
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0)
    return pts[-1][1]
