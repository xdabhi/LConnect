"""System sensors from hwmon, DRM sysfs, psutil and nvidia-smi."""

from __future__ import annotations

import glob
import json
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
# DDR5 SPD hub (spd5118) and DDR4 thermal sensor (jc42) temperatures
MEM_DRIVERS = ["spd5118", "jc42"]
# Where a root helper (`lconnect memory-info --write`) leaves the memory speed
# for a daemon that can't read the SMBIOS tables itself.
MEMORY_INFO_PATHS = ["/run/lconnect/memory.json"]

METRICS = {
    "cpu_temp": ("CPU", "°C"),
    "gpu_temp": ("GPU", "°C"),
    "coolant_temp": ("Liquid", "°C"),
    "cpu_load": ("CPU load", "%"),
    "gpu_load": ("GPU load", "%"),
    "ram_used": ("RAM", "%"),
    "mem_temp": ("RAM temp", "°C"),
    "mem_speed": ("RAM speed", "MT/s"),
    "mem_used_gb": ("RAM used", "GB"),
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


def memory_temp_paths() -> list[str]:
    """temp*_input files of every memory module's sensor (one per DIMM)."""
    out = []
    for hw in sorted(glob.glob("/sys/class/hwmon/hwmon*")):
        if (_read(os.path.join(hw, "name")) or "") in MEM_DRIVERS:
            out.extend(sorted(glob.glob(os.path.join(hw, "temp*_input"))))
    return out


def _dmi_word(raw: bytes, off: int) -> int:
    return int.from_bytes(raw[off : off + 2], "little") if len(raw) >= off + 2 else 0


def _dmi_dword(raw: bytes, off: int) -> int:
    return int.from_bytes(raw[off : off + 4], "little") if len(raw) >= off + 4 else 0


def dmi_memory_speed(raw: bytes) -> int | None:
    """Running speed (MT/s) of one SMBIOS type 17 (memory device) entry.

    Uses the configured speed (what the module runs at, XMP/EXPO included)
    before the rated speed, and the 32-bit extended fields when the 16-bit
    ones say 0xFFFF. None for an empty slot.
    """
    if len(raw) < 0x17 or raw[0] != 17:
        return None
    length = raw[1]
    raw = raw[:length]
    size = _dmi_word(raw, 0x0C)
    if size == 0:
        return None  # no module in this slot
    configured = _dmi_word(raw, 0x20) if length >= 0x22 else 0
    if configured == 0xFFFF:
        configured = _dmi_dword(raw, 0x58) if length >= 0x5C else 0
    rated = _dmi_word(raw, 0x15)
    if rated == 0xFFFF:
        rated = _dmi_dword(raw, 0x54) if length >= 0x58 else 0
    speed = configured or rated
    return speed or None


def dmi_memory_info(root: str = "/sys/firmware/dmi/entries") -> dict | None:
    """Memory speed from the SMBIOS tables (readable by root only)."""
    speeds = []
    for entry in sorted(glob.glob(os.path.join(root, "17-*", "raw"))):
        try:
            with open(entry, "rb") as fh:
                v = dmi_memory_speed(fh.read())
        except OSError:
            return None
        if v:
            speeds.append(v)
    if not speeds:
        return None
    return {"speed_mts": max(speeds), "modules": len(speeds)}


def stored_memory_info(paths: list[str] | None = None) -> dict | None:
    for p in paths or MEMORY_INFO_PATHS:
        try:
            with open(p, encoding="utf-8") as fh:
                data = json.load(fh)
            if isinstance(data, dict) and data.get("speed_mts"):
                return data
        except (OSError, ValueError):
            continue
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
        self._mem_speed: tuple[float, float | None] = (-1e9, None)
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
        if metric == "mem_used_gb":
            vm = psutil.virtual_memory()
            return (vm.total - vm.available) / 1e9
        if metric == "mem_temp":
            return self._mem_temp()
        if metric == "mem_speed":
            return self._memory_speed()
        if metric == "cpu_freq":
            f = psutil.cpu_freq()
            return f.current if f else None
        return None

    def _mem_temp(self) -> float | None:
        choice = self.overrides.get("mem_temp", "auto")
        if choice and choice != "auto":
            path = hwmon_sensors().get(choice) or (choice if os.path.exists(choice) else None)
            v = _read(path) if path else None
            return int(v) / 1000 if v else None
        temps = []
        for path in memory_temp_paths():
            v = _read(path)
            if v:
                temps.append(int(v) / 1000)
        return max(temps) if temps else None  # the warmest module

    def _memory_speed(self) -> float | None:
        at, value = self._mem_speed
        if value is not None or time.monotonic() - at < 60:
            return value  # it doesn't change while running; retry a miss each minute
        info = dmi_memory_info() or stored_memory_info()
        value = float(info["speed_mts"]) if info else None
        self._mem_speed = (time.monotonic(), value)
        return value

    def snapshot(self, metrics: list[str] | None = None) -> dict[str, float | None]:
        names = metrics or list(METRICS)
        return {m: self.read(m) for m in names}


def available_sources() -> list[str]:
    return ["auto", *hwmon_sensors().keys()]
