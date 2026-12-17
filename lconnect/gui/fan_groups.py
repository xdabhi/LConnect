"""What the Cooling page shows, kept apart from Qt so it can be tested headless.

The page lists one row per fan group the daemon reports (a wireless fan group,
an AIO's radiator fans, an AIO's pump) and edits one row at a time. Each row
keeps its own curve: picking a preset points the row at that shared curve, and
editing the points saves a private copy under ``custom:<device id>:<part>`` so
other rows using the same preset don't change with it.
"""

from __future__ import annotations

import copy

from .. import config as cfgmod

CUSTOM_PREFIX = "custom:"

SENSOR_LABELS = {"cpu_temp": "CPU", "gpu_temp": "GPU", "coolant_temp": "Coolant"}
BASE_SENSORS = ["cpu_temp", "gpu_temp", "coolant_temp"]

# Pump speed range the daemon maps 0-100 % onto, by wireless kind (see
# devices/wireless.py KINDS). Used only to label the curve in RPM.
PUMP_RPM = {"h2s": (1600, 3200), "h2c": (1600, 2500)}


def sensor_label(key: str) -> str:
    if key in SENSOR_LABELS:
        return SENSOR_LABELS[key]
    if key.startswith("hwmon:"):
        return key[len("hwmon:"):]
    return key


def custom_name(dev_id: str, part: str) -> str:
    return f"{CUSTOM_PREFIX}{dev_id}:{part}"


def is_custom(name: str) -> bool:
    return name.startswith(CUSTOM_PREFIX)


def presets(cfg: dict) -> list[str]:
    """Curves the user can pick by name: everything but the rows' private copies."""
    return sorted(n for n in cfg.get("curves", {}) if not is_custom(n))


def _rpm_avg(values) -> int | None:
    vals = [int(v) for v in (values or []) if v]
    return round(sum(vals) / len(vals)) if vals else None


def groups(status: dict) -> list[dict]:
    """One dict per controllable fan group, in the daemon's device order.

    Keys: dev_id, part ("fans" or "pump"), name, count (fans; None for a pump),
    rpm (live average, None if unknown), pct (duty the daemon last chose, None
    when the hardware decides), pump_rpm_range ((lo, hi) or None).
    """
    out: list[dict] = []
    for d in status.get("devices", []):
        wireless = d.get("type") == "wireless"
        wired_aio = d.get("type") == "lcd" and d.get("is_aio") and not d.get("wireless_mode")
        if not (wireless or wired_aio):
            continue
        aio = bool(d.get("is_aio"))
        cooling = d.get("cooling") or {}
        count = d.get("fan_count", 0) if wireless else 3
        out.append({
            "dev_id": d["id"],
            "part": "fans",
            "name": f"{d['display']} · radiator fans" if aio else d["display"],
            "count": count,
            "rpm": _rpm_avg(d.get("fan_rpm")),
            "pct": cooling.get("fan_pct"),
            "pump_rpm_range": None,
        })
        if aio:
            out.append({
                "dev_id": d["id"],
                "part": "pump",
                "name": f"{d['display']} · pump",
                "count": None,
                "rpm": int(d["pump_rpm"]) if d.get("pump_rpm") else None,
                "pct": cooling.get("pump_pct"),
                "pump_rpm_range": PUMP_RPM.get(d.get("kind"), (1600, 2500)) if wireless else None,
            })
    return out


def spec_for(cfg: dict, dev_id: str, part: str) -> dict:
    return cfgmod.pump_for(cfg, dev_id) if part == "pump" else cfgmod.cooling_for(cfg, dev_id)


def default_spec(part: str) -> dict:
    return dict(cfgmod.DEFAULT_PUMP if part == "pump" else cfgmod.DEFAULT_COOLING)


def effective_sensor(cfg: dict, spec: dict) -> str:
    """The temperature that drives a row: its own choice, else its curve's."""
    if spec.get("sensor"):
        return spec["sensor"]
    return cfg.get("curves", {}).get(spec.get("curve", ""), {}).get("sensor", "cpu_temp")


def curve_points(cfg: dict, name: str) -> list[list[float]]:
    curve = cfg.get("curves", {}).get(name) or cfgmod.DEFAULT_CURVES.get(name) or cfgmod.DEFAULT_CURVES["Balanced"]
    return [list(map(float, p)) for p in curve.get("points", [])]


def control_text(cfg: dict, spec: dict) -> str:
    mode = spec.get("mode", "curve")
    if mode == "fixed":
        return f"Fixed {int(spec.get('percent', 50))}%"
    if mode == "hardware":
        return "Hardware"
    name = spec.get("curve", "")
    return "Curve · Custom" if is_custom(name) else f"Curve · {name}"


def temp_text(cfg: dict, spec: dict, values: dict) -> str:
    key = effective_sensor(cfg, spec)
    v = values.get(key)
    return f"{sensor_label(key)}  {v:.0f}°C" if isinstance(v, (int, float)) else f"{sensor_label(key)}  --"


def speed_text(group: dict, spec: dict) -> str:
    parts = []
    if group.get("rpm"):
        parts.append(f"{group['rpm']} RPM")
    pct = group.get("pct")
    if spec.get("mode") == "hardware" or pct is None:
        parts.append("hardware" if spec.get("mode") == "hardware" else "--")
    else:
        parts.append(f"{pct:.0f}%")
    return " · ".join(parts)


def pct_to_rpm(pct: float, rng: tuple[int, int]) -> int:
    lo, hi = rng
    return round(lo + max(0.0, min(100.0, pct)) / 100 * (hi - lo))


def apply_row(cfg: dict, dev_id: str, part: str, *, mode: str, sensor: str, percent: int,
              preset: str | None, points: list[list[float]]) -> dict:
    """Write one row's settings into cfg (in place) and return cfg.

    ``preset`` is the shared curve the row points at, or None for its own copy
    of ``points``. Pointing back at a preset drops the row's private copy.
    """
    curves = cfg.setdefault("curves", copy.deepcopy(cfgmod.DEFAULT_CURVES))
    own = custom_name(dev_id, part)
    pts = sorted([float(t), float(d)] for t, d in points)
    if preset and preset in curves and curve_points(cfg, preset) == pts:
        curve = preset
        curves.pop(own, None)
    else:
        curve = own
        curves[own] = {"sensor": sensor or "cpu_temp", "points": pts}
    spec = {"mode": mode, "curve": curve, "percent": int(percent), "sensor": sensor}
    entry = cfg.setdefault("cooling", {}).setdefault(dev_id, {})
    if part == "pump":
        entry["pump"] = spec
    else:
        entry.update(spec)
    return cfg
