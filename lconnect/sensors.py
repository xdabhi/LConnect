"""System sensors from hwmon, DRM sysfs, psutil and nvidia-smi."""

from __future__ import annotations

import glob
import logging
import os
import shutil
import subprocess
import threading
import time

import psutil

log = logging.getLogger(__name__)

CPU_DRIVERS = ["k10temp", "zenpower", "coretemp", "cpu_thermal", "x86_pkg_temp"]
CPU_LABEL_PREF = ["Tctl", "Tdie", "Package id 0", "CPU", ""]
GPU_DRIVERS = ["amdgpu", "nouveau", "i915", "xe", "radeon"]

METRICS = {
    "cpu_temp": ("CPU", "°C"),
    "gpu_temp": ("GPU", "°C"),
    "coolant_temp": ("Liquid", "°C"),
    "cpu_load": ("CPU load", "%"),
    "gpu_load": ("GPU load", "%"),
    "ram_used": ("RAM", "%"),
    "cpu_freq": ("CPU clock", "MHz"),
    "pump_rpm": ("Pump", "RPM"),
    "fan_rpm": ("Fans", "RPM"),
}


def _read(path: str) -> str | None:
    try:
        with open(path, encoding="ascii", errors="ignore") as fh:
            return fh.read().strip()
    except OSError:
        return None


def hwmon_sensors() -> dict[str, str]:
    """Map 'hwmon:<driver>/<label>' -> temp*_input path for every temperature input."""
    out: dict[str, str] = {}
    for hw in sorted(glob.glob("/sys/class/hwmon/hwmon*")):
        name = _read(os.path.join(hw, "name")) or os.path.basename(hw)
        for inp in sorted(glob.glob(os.path.join(hw, "temp*_input"))):
            label = _read(inp.replace("_input", "_label")) or os.path.basename(inp).replace("_input", "")
            key = f"hwmon:{name}/{label}"
            if key in out:
                key = f"{key} ({os.path.basename(hw)})"
            out[key] = inp
    return out


def _first_hwmon(drivers: list[str], labels: list[str]) -> str | None:
    sensors = hwmon_sensors()
    for drv in drivers:
        for lab in labels:
            for key, path in sensors.items():
                d, _, l = key[len("hwmon:"):].partition("/")
                if d == drv and (not lab or l == lab):
                    return path
    return None


class NvidiaSmi:
    def __init__(self) -> None:
        self.binary = shutil.which("nvidia-smi")
        self._cache: tuple[float, float | None, float | None] = (0.0, None, None)
        self._lock = threading.Lock()

    def read(self) -> tuple[float | None, float | None]:
        if not self.binary:
            return None, None
        with self._lock:
            at, temp, load = self._cache
            if time.monotonic() - at < 2.0:
                return temp, load
            try:
                out = subprocess.run(
                    [self.binary, "--query-gpu=temperature.gpu,utilization.gpu", "--format=csv,noheader,nounits"],
                    capture_output=True, text=True, timeout=3,
                ).stdout.splitlines()
                t, l = (float(x) for x in out[0].split(","))
                self._cache = (time.monotonic(), t, l)
                return t, l
            except Exception:  # noqa: BLE001 - any failure means "no reading"
                self._cache = (time.monotonic(), None, None)
                return None, None


class Sensors:
    """Reads named metrics. ``extra`` holds values the daemon injects (coolant etc.)."""

    def __init__(self, overrides: dict | None = None) -> None:
        self.overrides = overrides or {}
        self.extra: dict[str, float] = {}
        self._nv = NvidiaSmi()
        self._paths: dict[str, str | None] = {}
        psutil.cpu_percent(None)

    def _path(self, metric: str) -> str | None:
        if metric in self._paths:
            return self._paths[metric]
        choice = self.overrides.get(metric, "auto")
        path = None
        if choice and choice != "auto":
            path = hwmon_sensors().get(choice) or (choice if os.path.exists(choice) else None)
        elif metric == "cpu_temp":
            path = _first_hwmon(CPU_DRIVERS, CPU_LABEL_PREF)
        elif metric == "gpu_temp":
            path = _first_hwmon(GPU_DRIVERS, ["junction", "edge", ""])
        self._paths[metric] = path
        return path

    def read(self, metric: str) -> float | None:
        if metric in self.extra:
            return self.extra[metric]
        if metric.startswith("hwmon:"):
            path = hwmon_sensors().get(metric)
            v = _read(path) if path else None
            return int(v) / 1000 if v else None
        if metric in ("cpu_temp", "gpu_temp"):
            path = self._path(metric)
            if path:
                v = _read(path)
                if v:
                    return int(v) / 1000
                self._paths.pop(metric, None)
            if metric == "gpu_temp":
                return self._nv.read()[0]
            return None
        if metric == "cpu_load":
            return psutil.cpu_percent(None)
        if metric == "gpu_load":
            for p in glob.glob("/sys/class/drm/card*/device/gpu_busy_percent"):
                v = _read(p)
                if v:
                    return float(v)
            return self._nv.read()[1]
        if metric == "ram_used":
            return psutil.virtual_memory().percent
        if metric == "cpu_freq":
            f = psutil.cpu_freq()
            return f.current if f else None
        return None

    def snapshot(self, metrics: list[str] | None = None) -> dict[str, float | None]:
        names = metrics or list(METRICS)
        return {m: self.read(m) for m in names}


def available_sources() -> list[str]:
    return ["auto", *hwmon_sensors().keys()]
