"""The LConnect daemon: owns the USB devices and applies the configuration."""

from __future__ import annotations

import copy
import hashlib
import json
import logging
import signal
import threading
import time
from pathlib import Path

from . import config as cfgmod
from . import effects, ids, render
from .devices.lcd import HydroShift2, LcdPanel
from .devices.led_ring import LedRing
from .devices import thermalright as tr
from .devices.wireless import WirelessController, build_aio_params
from .ipc import IpcServer
from .openrgb_bridge import OpenRGBBridge, is_lconnect_owned, is_selected
from .sensors import Sensors, available_sources
from .usbio import UsbError, find_all, locate

log = logging.getLogger(__name__)

STREAM_FPS = 30


def _pct_to_pwm(pct: float) -> int:
    return int(round(max(0.0, min(100.0, pct)) * 2.55))


def _spec_hash(obj) -> str:
    return hashlib.sha1(json.dumps(obj, sort_keys=True).encode()).hexdigest()


class Service:
    def __init__(self, config_path: Path | None = None) -> None:
        self.config_path = config_path or cfgmod.config_path()
        self.cfg = cfgmod.load(self.config_path)
        self.cfg_version = 0
        self.sensors = Sensors(self.cfg.get("sensors"))
        self.wireless: WirelessController | None = None
        self.panels: dict[str, LcdPanel] = {}
        self.rings: dict[str, LedRing] = {}
        self.coolers: dict[str, tr.ThermalrightLed] = {}
        self._cooler_rejected: set[str] = set()
        self._cooler_threads: dict[str, threading.Thread] = {}
        self.openrgb = OpenRGBBridge()
        self._configure_openrgb()
        self.values: dict[str, float | None] = {}
        self._smoothed: dict[str, float] = {}
        self.cooling_state: dict[str, dict] = {}
        self.errors: dict[str, str] = {}
        self._lock = threading.RLock()
        self._stop = threading.Event()
        self._light_dirty = threading.Event()
        self._applied_light: dict[str, str] = {}
        self._screen_threads: dict[str, threading.Thread] = {}
        self._screen_frames: dict[str, float] = {}
        self.ipc = IpcServer(self.handle)

    # ------------------------------------------------------------------
    # lifecycle
    def run(self) -> None:
        for sig in (signal.SIGTERM, signal.SIGINT):
            signal.signal(sig, lambda *_: self._stop.set())
        signal.signal(signal.SIGHUP, lambda *_: self.reload())
        self.scan()
        threads = [
            threading.Thread(target=self._loop, args=(self.control_tick, 1.0), name="control", daemon=True),
            threading.Thread(target=self._loop, args=(self.scan, 5.0), name="hotplug", daemon=True),
            threading.Thread(target=self._lighting_loop, name="lighting", daemon=True),
        ]
        for t in threads:
            t.start()
        self.ipc.start()
        log.info("LConnect daemon running (config: %s, socket: %s)", self.config_path, self.ipc.path)
        self._stop.wait()
        self.shutdown()

    def shutdown(self) -> None:
        log.info("Shutting down")
        self._stop.set()
        self.ipc.stop()
        for t in [*self._screen_threads.values(), *self._cooler_threads.values()]:
            t.join(timeout=2)
        if self.wireless:
            self.wireless.close()
        for p in self.panels.values():
            p.close()
        for r in self.rings.values():
            r.close()
        for c in self.coolers.values():
            c.close()
        self.openrgb.disconnect()

    def _loop(self, fn, interval: float) -> None:
        while not self._stop.is_set():
            start = time.monotonic()
            try:
                fn()
            except Exception:  # keep every loop alive
                log.exception("%s failed", fn.__name__)
            self._stop.wait(max(0.05, interval - (time.monotonic() - start)))

    def reload(self) -> None:
        self.set_config(cfgmod.load(self.config_path), save=False)

    def _configure_openrgb(self) -> None:
        o = self.cfg.get("openrgb", {})
        if (o.get("host"), o.get("port")) != (self.openrgb.host, self.openrgb.port):
            self.openrgb.disconnect()
            self.openrgb.host = o.get("host", "127.0.0.1")
            self.openrgb.port = int(o.get("port", 6742))

    def set_config(self, cfg: dict, save: bool = True) -> None:
        with self._lock:
            self.cfg = cfgmod._merge(cfgmod.DEFAULT_CONFIG, cfg)
            self.cfg_version += 1
            self.sensors.overrides = self.cfg.get("sensors", {})
            self.sensors._paths.clear()
            self._configure_openrgb()
            self._cooler_rejected.clear()  # a forced model may now apply
        if save:
            cfgmod.save(self.cfg, self.config_path)
        self._light_dirty.set()

    # ------------------------------------------------------------------
    # devices
    def scan(self) -> None:
        if self.wireless is None and WirelessController.present():
            w = WirelessController()
            try:
                w.open()
                w.listeners.append(self._light_dirty.set)
                w.start()
                self.wireless = w
                self.errors.pop("wireless", None)
            except UsbError as exc:
                self.errors["wireless"] = str(exc)
                w.close()
        for (vid, pid), model in ids.LCD_MODELS.items():
            for dev in find_all([(vid, pid)]):
                key = locate(dev).key
                if key in self.panels:
                    continue
                try:
                    panel = (HydroShift2 if model.is_aio else LcdPanel)(dev, model)
                    panel.initialize()
                except (UsbError, Exception) as exc:  # noqa: BLE001 - keep scanning other devices
                    self.errors[key] = f"{model.name}: {exc}"
                    log.warning("Cannot open %s: %s", model.name, exc)
                    continue
                self.panels[key] = panel
                self.errors.pop(key, None)
                self._start_screen(key)
                self._light_dirty.set()
        for dev in find_all([ids.US88_LED_ID]):
            key = locate(dev).key
            if key in self.rings:
                continue
            try:
                self.rings[key] = LedRing(dev)
                self._light_dirty.set()
            except UsbError as exc:
                self.errors[key] = str(exc)
        for dev in find_all([ids.THERMALRIGHT_LED_ID]):
            key = locate(dev).key
            if key in self.coolers or key in self._cooler_rejected:
                continue
            try:
                cooler = tr.ThermalrightLed(dev)
                cooler.identify(tr.spec_for(self.cfg, key).get("model", "auto"))
            except UsbError as exc:
                self.errors[key] = f"Thermalright LED: {exc}"
                continue
            if cooler.model is None:
                self.errors[key] = (f"Thermalright LED device (model byte {cooler.pm}) isn't supported yet; "
                                    "only the MC-3 Digital is. Set thermalright.<id>.model to \"mc3\" to force it.")
                self._cooler_rejected.add(key)  # don't ask it again on every scan
                cooler.close()
                continue
            self.coolers[key] = cooler
            self.errors.pop(key, None)
            t = threading.Thread(target=self._cooler_worker, args=(key,), name=f"cooler-{key}", daemon=True)
            self._cooler_threads[key] = t
            t.start()
        for vidpid, name in ids.DESKTOP_MODE_IDS.items():
            if find_all([vidpid]):
                self.errors[f"desktop:{vidpid}"] = f"{name}: panel is in desktop (virtual monitor) mode; switch it back to L-Connect mode by power-cycling."

    def _drop_panel(self, key: str, exc: Exception) -> None:
        panel = self.panels.pop(key, None)
        if panel:
            log.warning("%s lost: %s", panel.model.name, exc)
            self.errors[key] = f"{panel.model.name}: {exc}"
            panel.close()

    def device_list(self) -> list[dict]:
        names = self.cfg.get("names", {})
        out = []
        wireless_aio = False
        if self.wireless:
            for d in self.wireless.snapshot():
                wireless_aio |= d.is_aio
                info = d.to_dict()
                info.update(type="wireless", display=names.get(d.id) or info["name"], cooling=self.cooling_state.get(d.id))
                out.append(info)
        for key, p in self.panels.items():
            info = {
                "id": key, "type": "lcd", "name": p.model.name, "display": names.get(key) or p.model.name,
                "width": p.model.width, "height": p.model.height, "rotation": p.model.default_rotation,
                "firmware": p.firmware, "is_aio": p.is_aio, "fps": round(self._screen_frames.get(key, 0.0), 1),
            }
            if isinstance(p, HydroShift2):
                t = p._telemetry
                info.update(
                    wireless_mode=p.wireless_mode,
                    coolant_temp=t.coolant_temp if t else None,
                    pump_rpm=t.pump_rpm if t else None,
                    fan_rpm=t.fan_rpm if t else None,
                    zones=[24],
                    cooling=self.cooling_state.get(key),
                )
            out.append(info)
        for key, c in self.coolers.items():
            out.append({
                "id": key, "type": "thermalright", "name": c.name, "display": names.get(key) or c.name,
                "model": c.model.key if c.model else None, "pm": c.pm, "sub": c.sub, "identified": c.source,
            })
        for key, r in self.rings.items():
            out.append({"id": key, "type": "ledring", "name": r.name, "display": names.get(key) or r.name, "zones": [r.led_count]})
        if self.cfg.get("openrgb", {}).get("enabled", True):
            selectors = cfgmod.openrgb_selectors(self.cfg)
            for d in self.openrgb.devices():
                d.update(
                    type="openrgb",
                    display=names.get(d["id"]) or d.get("label") or d["name"],
                    controlled=is_selected(d, selectors),
                    owned_by_lconnect=is_lconnect_owned(d["name"]),
                )
                out.append(d)
        return out

    # ------------------------------------------------------------------
    # cooling
    def _read_metric(self, name: str) -> float | None:
        v = self.sensors.read(name)
        if v is None:
            self._smoothed.pop(name, None)
            return None
        prev = self._smoothed.get(name)
        # rise fast, fall slowly: avoids fans hunting on short load spikes
        alpha = 0.6 if prev is None or v > prev else 0.15
        s = v if prev is None else prev + alpha * (v - prev)
        self._smoothed[name] = s
        return s

    def _target_pct(self, spec: dict, curves: dict) -> float | None:
        mode = spec.get("mode", "curve")
        if mode == "hardware":
            return None
        if mode == "fixed":
            return float(spec.get("percent", 50))
        curve = curves.get(spec.get("curve", ""))
        if not curve:
            return 100.0
        temp = self._read_metric(spec.get("sensor") or curve.get("sensor", "cpu_temp"))
        if temp is None:
            return 100.0  # fail safe
        return cfgmod.interpolate(curve.get("points", []), temp)

    def control_tick(self) -> None:
        with self._lock:
            cfg = copy.deepcopy(self.cfg)
        curves = cfg.get("curves", {})
        coolant = None
        wireless_aio = False
        if self.wireless:
            self.wireless.fan_overrides = dict(cfg.get("wireless_fans") or {})
            for d in self.wireless.snapshot():
                if d.is_aio:
                    wireless_aio = True
                    if d.coolant_temp:
                        coolant = float(d.coolant_temp)
        for key, p in list(self.panels.items()):
            if isinstance(p, HydroShift2):
                p.wireless_mode = wireless_aio
                if not wireless_aio:
                    t = p.telemetry()
                    if t and t.coolant_temp:
                        coolant = float(t.coolant_temp)
        if coolant is not None:
            self.sensors.extra["coolant_temp"] = coolant
        else:
            self.sensors.extra.pop("coolant_temp", None)
        snap = self.sensors.snapshot(["cpu_temp", "gpu_temp", "cpu_load", "gpu_load", "ram_used", "cpu_freq", "coolant_temp",
                                      "mem_temp", "mem_speed", "mem_used_gb"])
        pump_rpm = None

        if self.wireless:
            for d in self.wireless.snapshot():
                spec = cfgmod.cooling_for(cfg, d.id)
                pct = self._target_pct(spec, curves)
                state = {"fan_pct": pct}
                try:
                    if d.is_aio:
                        pump = cfgmod.pump_for(cfg, d.id)
                        pump_pct = self._target_pct(pump, curves)
                        state["pump_pct"] = pump_pct
                        lo, hi = d.info.pump_rpm or (1600, 2500)
                        rpm = lo + (pump_pct if pump_pct is not None else 80) / 100 * (hi - lo)
                        if pump_pct is not None or pct is not None:
                            self.wireless.set_aio_params(d.id, build_aio_params(
                                pump_rpm=int(rpm), kind=d.kind, cpu_temp=snap.get("cpu_temp"), cpu_load=snap.get("cpu_load"),
                                gpu_temp=snap.get("gpu_temp"), gpu_load=snap.get("gpu_load")))
                        pump_rpm = d.pump_rpm
                    if pct is not None:
                        duty = _pct_to_pwm(pct)
                        pwm = [duty] * 4
                        if d.is_aio:
                            pwm[3] = 128
                        state["pwm"] = self.wireless.set_fan_pwm(d.id, pwm)
                except (UsbError, KeyError) as exc:
                    self.errors[d.id] = str(exc)
                self.cooling_state[d.id] = state

        for key, p in list(self.panels.items()):
            if not isinstance(p, HydroShift2) or p.wireless_mode:
                continue
            spec = cfgmod.cooling_for(cfg, key)
            pump = cfgmod.pump_for(cfg, key)
            fan_pct = self._target_pct(spec, curves)
            pump_pct = self._target_pct(pump, curves)
            if fan_pct is None and pump_pct is None:
                continue  # leave the pump head on its own (motherboard PWM) control
            duty = _pct_to_pwm(fan_pct if fan_pct is not None else 60)
            try:
                p.set_cooling(pump_pct if pump_pct is not None else 80, (duty, duty, duty))
                t = p._telemetry
                pump_rpm = t.pump_rpm if t else pump_rpm
            except UsbError as exc:
                self._drop_panel(key, exc)
            self.cooling_state[key] = {"fan_pct": fan_pct, "pump_pct": pump_pct}
        if pump_rpm:
            snap["pump_rpm"] = float(pump_rpm)
        self.values = snap

    # ------------------------------------------------------------------
    # lighting
    def _lighting_targets(self, cfg: dict) -> list[tuple[str, str, list[int], dict]]:
        """(kind, id, zones, spec) for every lighting target that has a spec."""
        out = []
        light = cfg.get("lighting", {})
        if self.wireless:
            for d in self.wireless.snapshot():
                if d.led_count:
                    out.append(("wireless", d.id, d.zone_led_counts(), cfgmod.lighting_for(cfg, d.id)))
        for key, p in self.panels.items():
            if isinstance(p, HydroShift2) and not p.wireless_mode:
                out.append(("h2ring", key, [24], cfgmod.lighting_for(cfg, key)))
        for key, r in self.rings.items():
            out.append(("ledring", key, [r.led_count], cfgmod.lighting_for(cfg, key)))
        if cfg.get("openrgb", {}).get("enabled", True):
            follow = cfg.get("openrgb", {}).get("follow_global", True)
            selectors = cfgmod.openrgb_selectors(cfg)
            self._apply_zone_sizes(cfg, selectors)
            for d in self.openrgb.devices():
                if not is_selected(d, selectors):
                    continue  # only devices the user picked
                spec = light.get(d["id"]) or (light.get("*") if follow else None)
                out.append(("openrgb", d["id"], d["zones"], copy.deepcopy(spec) if spec else None))
        return [t for t in out if t[3] and t[3].get("effect") != "none"]

    def _apply_zone_sizes(self, cfg: dict, selectors: list) -> None:
        """Send OpenRGB the LED counts set for resizable zones (motherboard ARGB
        headers): openrgb.zone_sizes = {"openrgb:<device>": {"<zone index>": <leds>}}."""
        sizes = cfg.get("openrgb", {}).get("zone_sizes") or {}
        if not sizes:
            return
        for d in self.openrgb.devices():
            want = sizes.get(d["id"])
            if not isinstance(want, dict) or not is_selected(d, selectors):
                continue
            info = d.get("zone_info") or []
            for k, v in want.items():
                try:
                    zi, n = int(k), max(0, int(v))
                except (TypeError, ValueError):
                    continue
                if zi < len(info) and info[zi]["resizable"] and info[zi]["leds"] != n:
                    try:
                        self.openrgb.resize_zone(d["id"], zi, n)
                    except RuntimeError as exc:
                        self.errors[d["id"]] = str(exc)

    def _lighting_loop(self) -> None:
        last_static = 0.0
        targets: list = []
        start = time.monotonic()
        while not self._stop.is_set():
            if self._light_dirty.is_set() or not targets or time.monotonic() - last_static > 5:
                self._light_dirty.clear()
                with self._lock:
                    cfg = copy.deepcopy(self.cfg)
                try:
                    targets = self._lighting_targets(cfg)
                    self._apply_hardware_lighting(targets)
                except Exception:
                    log.exception("lighting update failed")
                last_static = time.monotonic()
                force = True
            else:
                force = False
            t = time.monotonic() - start
            for kind, dev_id, zones, spec in targets:
                if kind not in ("ledring", "openrgb"):
                    continue
                if not effects.spec_animated(spec) and not force:
                    continue
                colors = effects.zoned_frame(spec, t, zones) if kind == "openrgb" else effects.frame(spec, t, zones)
                try:
                    if kind == "ledring" and dev_id in self.rings:
                        self.rings[dev_id].show(colors)
                    elif kind == "openrgb":
                        self.openrgb.show(dev_id, colors)
                except UsbError as exc:
                    self.errors[dev_id] = str(exc)
                    self.rings.pop(dev_id, None)
            self._stop.wait(1 / STREAM_FPS)

    def _apply_hardware_lighting(self, targets) -> None:
        for kind, dev_id, zones, spec in targets:
            if kind not in ("wireless", "h2ring"):
                continue
            key = _spec_hash([spec, zones])
            if kind == "wireless" and self.wireless and self._applied_light.get(dev_id) == key:
                dev = self.wireless.get(dev_id)
                sent = self.wireless.uploaded_effects.get(dev_id)
                if dev and sent and dev.effect_index != sent[0] and not dev.mb_sync and time.monotonic() - sent[1] > 15:
                    log.info("%s lost its effect (power cycle?); re-uploading", dev_id)
                    self._applied_light.pop(dev_id, None)
            if self._applied_light.get(dev_id) == key:
                continue
            frames, interval = effects.loop_frames(spec, zones)
            try:
                if kind == "wireless" and self.wireless:
                    for attempt in range(3):
                        try:
                            self.wireless.upload_rgb(dev_id, frames, interval)
                            break
                        except ValueError:
                            frames = frames[::2] or frames[:1]  # too big: halve frame count
                            interval *= 2
                elif kind == "h2ring" and dev_id in self.panels:
                    panel = self.panels[dev_id]
                    if isinstance(panel, HydroShift2):
                        panel.set_ring(frames, max(1, min(255, round(interval * 1.6))))
                self._applied_light[dev_id] = key
                self.errors.pop(f"light:{dev_id}", None)
            except (UsbError, KeyError, ValueError) as exc:
                self.errors[f"light:{dev_id}"] = str(exc)
                log.warning("Lighting %s failed: %s", dev_id, exc)

    # ------------------------------------------------------------------
    # Thermalright LED devices (MC-3 Digital RAM cooler)
    def _cooler_worker(self, key: str) -> None:
        renderer = tr.ColorRenderer()
        start = time.monotonic()
        while not self._stop.is_set():
            cooler = self.coolers.get(key)
            if cooler is None:
                return
            t0 = time.monotonic()
            t = t0 - start
            with self._lock:
                spec = tr.spec_for(self.cfg, key)
                light = self.cfg.get("lighting", {})
                global_spec = copy.deepcopy(light.get(key) or light.get("*"))
            try:
                groups = len(tr.MC3_GROUPS)
                sync = None
                if spec.get("mode") == "sync":
                    if global_spec and global_spec.get("effect") not in (None, "none"):
                        sync = effects.frame(global_spec, t, [groups])
                    else:
                        sync = [(255, 255, 255)] * groups
                mask = tr.display_mask(tr.display_source(spec, t), self.values, spec.get("unit", "C"))
                colors = renderer.group_colors(spec, t, self.values, groups, sync)
                cooler.show(tr.compose(mask, colors))
                self.errors.pop(f"cooler:{key}", None)
            except UsbError as exc:
                log.warning("Thermalright %s lost: %s", key, exc)
                self.errors[key] = f"{cooler.name}: {exc}"
                self.coolers.pop(key, None)
                cooler.close()
                return
            except Exception as exc:  # noqa: BLE001 - keep the worker alive
                self.errors[f"cooler:{key}"] = str(exc)
                log.exception("Thermalright %s", key)
                self._stop.wait(2)
            self._stop.wait(max(0.0, 0.05 - (time.monotonic() - t0)))

    # ------------------------------------------------------------------
    # screens
    def _start_screen(self, key: str) -> None:
        t = threading.Thread(target=self._screen_worker, args=(key,), name=f"screen-{key}", daemon=True)
        self._screen_threads[key] = t
        t.start()

    def _screen_worker(self, key: str) -> None:
        source = None
        applied = None
        brightness = None
        frames = 0
        window = time.monotonic()
        while not self._stop.is_set():
            panel = self.panels.get(key)
            if panel is None:
                return
            spec = cfgmod.screen_for(self.cfg, key)
            rotation = spec.get("rotation")
            if rotation is None:
                rotation = panel.model.default_rotation
            size = render.logical_size((panel.model.width, panel.model.height), rotation)
            sig = _spec_hash([spec, rotation])
            try:
                if sig != applied:
                    if source:
                        source.close()
                    source = render.make_source(spec, size)
                    applied = sig
                    self.errors.pop(f"screen:{key}", None)
                if spec.get("brightness") != brightness:
                    panel.set_brightness(int(spec.get("brightness", 80)))
                    brightness = spec.get("brightness")
                t0 = time.monotonic()
                img, delay = source.next(self.values)
                panel.push_image(render.to_native(img, rotation))
                frames += 1
                if time.monotonic() - window >= 2:
                    self._screen_frames[key] = frames / (time.monotonic() - window)
                    frames, window = 0, time.monotonic()
                self._stop.wait(max(0.0, delay - (time.monotonic() - t0)))
            except UsbError as exc:
                self._drop_panel(key, exc)
                return
            except Exception as exc:  # bad file, ffmpeg missing...
                self.errors[f"screen:{key}"] = str(exc)
                log.warning("Screen %s: %s", key, exc)
                if source:
                    source.close()
                source = render.StaticSource(render.render_text(size, {"text": "Media error", "accent": "#ff5050"}))
                applied = sig
                self._stop.wait(2)
        if source:
            source.close()

    # ------------------------------------------------------------------
    # IPC
    def handle(self, req: dict) -> dict:
        cmd = req.get("cmd")
        if cmd == "ping":
            return {"ok": True}
        if cmd == "status":
            return {
                "ok": True,
                "devices": self.device_list(),
                "values": self.values,
                "errors": self.errors,
                "openrgb": {
                    "connected": self.openrgb.client is not None,
                    "error": self.openrgb.error,
                    "selectors": cfgmod.openrgb_selectors(self.cfg),
                },
                "wireless": {
                    "present": self.wireless is not None,
                    "master": self.wireless.master_mac.hex(":") if self.wireless else None,
                    "channel": self.wireless.channel if self.wireless else None,
                    "unbound": [d.to_dict() for d in self.wireless.others.values()] if self.wireless else [],
                },
            }
        if cmd == "get_config":
            with self._lock:
                return {"ok": True, "config": copy.deepcopy(self.cfg)}
        if cmd == "set_config":
            self.set_config(req["config"])
            return {"ok": True}
        if cmd == "sensors":
            return {"ok": True, "sources": available_sources(), "values": self.sensors.snapshot()}
        if cmd == "reapply_lighting":
            self._applied_light.clear()
            self._light_dirty.set()
            return {"ok": True}
        return {"ok": False, "error": f"unknown command {cmd!r}"}
