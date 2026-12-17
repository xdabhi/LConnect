"""Command line interface: ``lconnect <command>``."""

from __future__ import annotations

import argparse
import json
import logging
import os
import sys
import time
from pathlib import Path

from . import __version__
from . import config as cfgmod
from .effects import EFFECTS
from .ipc import DaemonNotRunning, IpcClient
from .render import MODES


def _client() -> IpcClient:
    return IpcClient()


def _resolve_targets(devices: list[dict], target: str, types: set[str]) -> list[str]:
    if target in ("all", "*"):
        return [d["id"] for d in devices if d["type"] in types]
    matches = [d["id"] for d in devices if d["id"] == target or d["id"].startswith(target) or d.get("display", "").lower() == target.lower()]
    if not matches:
        raise SystemExit(f"no device matches {target!r}; see `lconnect status`")
    return matches


def _update_config(mutator) -> None:
    c = _client()
    cfg = c.call("get_config")["config"]
    devices = c.call("status")["devices"]
    mutator(cfg, devices)
    c.call("set_config", config=cfg)


def cmd_daemon(args) -> None:
    from .service import Service

    Service(args.config).run()


def cmd_gui(args) -> None:
    from .gui.app import main

    main()


def cmd_status(args) -> None:
    st = _client().call("status")
    if args.json:
        print(json.dumps(st, indent=2, default=str))
        return
    v = st["values"]
    print("Sensors: " + ", ".join(f"{k}={v[k]:.0f}" for k in v if v[k] is not None))
    w = st["wireless"]
    if w["present"]:
        print(f"Wireless dongle: master {w['master']} channel {w['channel']}")
        for u in w["unbound"]:
            print(f"  (not bound to this dongle) {u['name']} {u['id']}")
    else:
        print("Wireless dongle: not found")
    print(f"OpenRGB: {'connected' if st['openrgb']['connected'] else st['openrgb']['error'] or 'disabled'}")
    print("Devices:")
    for d in st["devices"]:
        extra = []
        if d.get("fan_rpm"):
            extra.append("fans " + "/".join(str(r) for r in d["fan_rpm"]) + " rpm")
        if d.get("pump_rpm"):
            extra.append(f"pump {d['pump_rpm']} rpm")
        if d.get("coolant_temp"):
            extra.append(f"liquid {d['coolant_temp']}°C")
        if d["type"] == "lcd":
            extra.append(f"{d['width']}x{d['height']} {d.get('fps', 0)} fps")
        if d["type"] == "thermalright":
            extra.append(f"model byte {d.get('pm')} ({d.get('identified')})")
        if d["type"] == "openrgb":
            extra.append(f"type {d.get('type_name', '?')}")
            extra.append("controlled" if d.get("controlled") else
                         "driven by LConnect directly" if d.get("owned_by_lconnect") else "not selected")
        print(f"  [{d['type']:8}] {d['display']:<36} {d['id']}  {'  '.join(extra)}")
    for k, e in st["errors"].items():
        print(f"  ! {e}")


def cmd_fan(args) -> None:
    def mut(cfg, devices):
        for dev_id in _resolve_targets(devices, args.target, {"wireless", "lcd"}):
            c = cfg.setdefault("cooling", {}).setdefault(dev_id, {})
            key = c.setdefault("pump", {}) if args.pump else c
            if args.value == "hardware":
                key["mode"] = "hardware"
            elif args.value in cfg["curves"]:
                key.update(mode="curve", curve=args.value)
                if args.sensor is not None:
                    key["sensor"] = "" if args.sensor == "curve" else args.sensor
            else:
                key.update(mode="fixed", percent=max(0, min(100, int(args.value))))
    _update_config(mut)


def cmd_light(args) -> None:
    spec = {"effect": args.effect, "colors": args.color or ["#ff0000"], "speed": args.speed, "brightness": args.brightness, "direction": args.direction}

    def mut(cfg, devices):
        light = cfg.setdefault("lighting", {})
        if args.target in ("all", "*"):
            light.clear()
            light["*"] = spec
        else:
            by_id = {d["id"]: d for d in devices}
            for dev_id in _resolve_targets(devices, args.target, {"wireless", "lcd", "ledring", "openrgb"}):
                d = by_id.get(dev_id, {})
                if d.get("type") == "openrgb" and not d.get("controlled"):
                    print(f"note: {dev_id} is not in openrgb.devices, so LConnect leaves it alone; "
                          "add it in Settings or the config file")
                light[dev_id] = spec
    _update_config(mut)


def cmd_mc3(args) -> None:
    from .devices import thermalright as tr

    changes: dict = {}
    if args.mode:
        changes["mode"] = args.mode
    if args.color:
        tr._hex(args.color)
        changes["color"] = args.color if args.color.startswith("#") else "#" + args.color
    if args.brightness is not None:
        changes["brightness"] = max(0, min(100, args.brightness))
    if args.show:
        changes["display"] = args.show
        changes["circulate"] = False
    if args.circulate is not None:
        changes["circulate"] = args.circulate > 0
        if args.circulate > 0:
            changes["interval"] = args.circulate
    if args.unit:
        changes["unit"] = args.unit.upper()
    if args.model:
        changes["model"] = args.model

    def mut(cfg, devices):
        section = cfg.setdefault("thermalright", {})
        targets = ["*"] if args.target in ("all", "*") else _resolve_targets(devices, args.target, {"thermalright"})
        for dev_id in targets:
            section.setdefault(dev_id, {}).update(changes)
            print(f"{dev_id}: {json.dumps(tr.spec_for(cfg, dev_id), sort_keys=True)}")
    _update_config(mut)


def cmd_memory_info(args) -> None:
    """Memory speed from the SMBIOS tables (needs root); --write saves it for the daemon."""
    from .sensors import dmi_memory_info

    info = dmi_memory_info()
    if info is None:
        sys.exit("No memory speed in the SMBIOS tables (this needs root: sudo lconnect memory-info)")
    text = json.dumps(info)
    if args.write:
        Path(args.write).parent.mkdir(parents=True, exist_ok=True)
        Path(args.write).write_text(text + "\n", encoding="utf-8")
    print(text)


def cmd_screen(args) -> None:
    def mut(cfg, devices):
        for dev_id in _resolve_targets(devices, args.target, {"lcd"}):
            s = cfg.setdefault("screens", {}).setdefault(dev_id, {})
            s["mode"] = args.mode
            if args.path:
                s["path"] = args.path
            if args.text:
                s["text"] = args.text
            for k in ("brightness", "rotation", "fps"):
                if getattr(args, k) is not None:
                    s[k] = getattr(args, k)
            if args.background is not None:
                s["bg_path"] = os.path.abspath(os.path.expanduser(args.background)) if args.background else ""
            if args.dim is not None:
                s["bg_dim"] = max(0, min(80, args.dim))
            if args.layout is not None:
                s["modules"] = _read_layout(args.layout)
            if args.font is not None:
                s["font"] = "" if args.font in ("default", "sans") else args.font
    _update_config(mut)


def _read_layout(arg: str) -> list | None:
    """--layout: 'classic', a preset name, or a JSON file holding a module list
    (or a screen spec with a "modules" key)."""
    from .layout import PRESETS, preset_modules

    if arg in PRESETS:
        return preset_modules(arg)
    try:
        with open(os.path.expanduser(arg), encoding="utf-8") as fh:
            data = json.load(fh)
    except FileNotFoundError:
        raise SystemExit(f"{arg}: not a preset ({', '.join(PRESETS)}) or a file") from None
    except (OSError, ValueError) as exc:
        raise SystemExit(f"{arg}: {exc}") from None
    if isinstance(data, dict):
        data = data.get("modules")
    if data is not None and not (isinstance(data, list) and all(isinstance(m, dict) for m in data)):
        raise SystemExit(f"{arg}: expected a list of modules")
    return data


def cmd_config(args) -> None:
    if args.action == "path":
        print(cfgmod.config_path())
    else:
        print(json.dumps(cfgmod.load(), indent=2))


def cmd_diag(args) -> None:
    """Talk to the hardware directly (stop the daemon first)."""
    from . import ids
    from .devices.wireless import WirelessController, mac_str
    from .usbio import find_all, locate

    print("Known Lian Li USB devices:")
    all_ids = (ids.TX_IDS + ids.RX_IDS + list(ids.LCD_MODELS) + [ids.US88_LED_ID] + list(ids.DESKTOP_MODE_IDS)
               + [ids.THERMALRIGHT_LED_ID])
    for dev in find_all(all_ids):
        loc = locate(dev)
        print(f"  {loc.vid:04x}:{loc.pid:04x} bus {loc.bus} port {'.'.join(map(str, loc.port_path))} serial {loc.serial}")
    if WirelessController.present():
        w = WirelessController()
        try:
            w.open()
            print(f"Wireless master {mac_str(w.master_mac)} channel {w.channel}")
            raw: dict[bytes, bytes] = {}
            for _ in range(args.polls):
                w.poll()
                for rec in w.last_raw:
                    raw[bytes(rec[:6])] = rec
                time.sleep(1.0)
            print(f"Records the receiver reported over {args.polls} polls: {len(raw)}")
            for rec in raw.values():
                why = ""
                if len(rec) < 42:
                    why = "short"
                elif rec[41] != 0x1C:
                    why = f"bad marker {rec[41]:02x}"
                elif rec[18] == 0xFF:
                    why = "own dongle" if bytes(rec[:6]) == w.master_mac else f"another master dongle on ch {rec[12]}"
                elif rec[:6] == b"\x00" * 6:
                    why = "empty mac"
                print(f"  raw {mac_str(rec[:6])} type={rec[18] if len(rec) > 18 else '?'} {why or 'device'}: {rec.hex()}")
            for d in list(w.devices.values()) + list(w.others.values()):
                bound = "bound" if d.master_mac == w.master_mac else f"master {mac_str(d.master_mac)}"
                print(f"  {d.info.name:<34} {d.id} rx={d.rx_type} ch={d.channel} fans={d.fan_count}{'' if d.reported_fans == d.fan_count else f' (reports {d.reported_fans})'} rpm={d.fan_rpms} pwm={d.current_pwm} types={d.fan_types.hex()} effect={d.effect_index.hex()} mblight={int(d.mb_sync)}{' rpm-sync=likely-on' if d.rpm_sync_suspected else ''} seq={d.cmd_seq} {bound}")
        finally:
            w.close()
    from .devices import thermalright as tr

    for dev in find_all([ids.THERMALRIGHT_LED_ID]):
        cooler = tr.ThermalrightLed(dev)
        try:
            got = cooler.handshake()
            if got:
                pm, sub = got
                model = tr.MODELS_BY_PM.get(pm)
                print(f"Thermalright LED {cooler.id}: model byte {pm}, sub {sub} -> {model.name if model else 'not supported'}")
            else:
                cached = tr.load_cached(cooler.id)
                print(f"Thermalright LED {cooler.id}: no handshake reply (it answers once per power cycle); "
                      f"cached: {cached or 'none'}")
            if args.test_pattern:
                mask = tr.display_mask("speed", {"mem_speed": 8888})
                mask[:3] = [True] * 3
                cooler.show(tr.compose(mask, [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255), (255, 0, 255)]))
                print("  test pattern sent (8888, digits red/green/blue/white)")
        finally:
            cooler.close()
    from .sensors import Sensors

    s = Sensors()
    print("Memory: " + ", ".join(f"{m}={s.read(m)}" for m in ("mem_temp", "mem_speed", "mem_used_gb", "ram_used")))

    from .devices.lcd import HydroShift2, LcdPanel

    for vidpid, model in ids.LCD_MODELS.items():
        for dev in find_all([vidpid]):
            p = (HydroShift2 if model.is_aio else LcdPanel)(dev, model)
            try:
                p.initialize()
                print(f"{model.name}: firmware {p.firmware}")
                if isinstance(p, HydroShift2):
                    t = p.telemetry()
                    print(f"  coolant {t.coolant_temp if t else '?'}°C pump {t.pump_rpm if t else '?'} rpm fans {t.fan_rpm if t else '?'}")
                if args.test_pattern:
                    from PIL import Image, ImageDraw

                    img = Image.new("RGB", (model.width, model.height), (20, 20, 40))
                    d = ImageDraw.Draw(img)
                    d.rectangle((10, 10, model.width - 10, model.height - 10), outline=(0, 200, 255), width=8)
                    d.line((0, 0, model.width, model.height), fill=(255, 80, 0), width=6)
                    p.push_image(img)
                    print("  test pattern sent")
            finally:
                p.close()


def main(argv: list[str] | None = None) -> None:
    ap = argparse.ArgumentParser(prog="lconnect", description="Lian Li fan, AIO LCD, screen and RGB control for Linux")
    ap.add_argument("--version", action="version", version=f"lconnect {__version__}")
    ap.add_argument("-v", "--verbose", action="count", default=0)
    sub = ap.add_subparsers(dest="command")

    p = sub.add_parser("daemon", help="run the background service")
    p.add_argument("--config", type=Path, default=None)
    p.set_defaults(fn=cmd_daemon)

    sub.add_parser("gui", help="open the control panel").set_defaults(fn=cmd_gui)

    p = sub.add_parser("status", help="show devices and sensors")
    p.add_argument("--json", action="store_true")
    p.set_defaults(fn=cmd_status)

    p = sub.add_parser("fan", help="set fan (or --pump) speed: percent, curve name or 'hardware'")
    p.add_argument("target", help="device id/name or 'all'")
    p.add_argument("value")
    p.add_argument("--pump", action="store_true", help="set the AIO pump instead of the fans")
    p.add_argument("--sensor", help="temperature for this group's curve: cpu_temp, gpu_temp, coolant_temp, "
                   "an hwmon: source, or 'curve' to use the curve's own sensor")
    p.set_defaults(fn=cmd_fan)

    p = sub.add_parser("light", help="set an RGB effect")
    p.add_argument("target", help="device id/name or 'all'")
    p.add_argument("effect", choices=sorted(EFFECTS) + ["none"])
    p.add_argument("-c", "--color", action="append", help="#rrggbb, repeatable")
    p.add_argument("-s", "--speed", type=int, default=50)
    p.add_argument("-b", "--brightness", type=int, default=100)
    p.add_argument("-d", "--direction", choices=["cw", "ccw"], default="cw")
    p.set_defaults(fn=cmd_light)

    p = sub.add_parser("screen", help="choose what an LCD shows")
    p.add_argument("target", help="device id/name or 'all'")
    p.add_argument("mode", choices=sorted(MODES))
    p.add_argument("path", nargs="?")
    p.add_argument("--text")
    p.add_argument("--brightness", type=int)
    p.add_argument("--rotation", type=int, choices=[0, 90, 180, 270])
    p.add_argument("--fps", type=int)
    p.add_argument("--background", metavar="FILE",
                   help="sensors mode: image, GIF or video behind the modules ('' for the solid colour)")
    p.add_argument("--dim", type=int, metavar="PCT", help="sensors mode: darken the background by PCT percent")
    p.add_argument("--layout", metavar="NAME|FILE",
                   help="sensors mode: module layout: a preset (classic, ink_panels, top_stats, corner_clock) "
                        "or a JSON file with a module list")
    p.add_argument("--font", metavar="NAME",
                   help="sensors mode: font for the layout: jetbrains (JetBrains Mono Nerd Font), "
                        "default, or any installed font family")
    p.set_defaults(fn=cmd_screen)

    from .devices.thermalright import DISPLAY_SOURCES, MODES as TR_MODES

    p = sub.add_parser("mc3", aliases=["ram-cooler"], help="Thermalright MC-3 Digital RAM cooler: colours and display")
    p.add_argument("target", help="device id/name or 'all'")
    p.add_argument("--mode", choices=list(TR_MODES), help="colour mode (sync = follow the LConnect lighting effect)")
    p.add_argument("-c", "--color", help="#rrggbb for monochrome / breathe")
    p.add_argument("-b", "--brightness", type=int)
    p.add_argument("--show", choices=list(DISPLAY_SOURCES), help="what the digits show")
    p.add_argument("--circulate", type=int, metavar="SECONDS", help="rotate temp/speed/used every SECONDS (0 = off)")
    p.add_argument("--unit", choices=["C", "F", "c", "f"])
    p.add_argument("--model", choices=["auto", "mc3"], help="force the model when the handshake can't tell")
    p.set_defaults(fn=cmd_mc3)

    p = sub.add_parser("memory-info", help="print the memory speed from the SMBIOS tables (root)")
    p.add_argument("--write", metavar="FILE", help="also save it where the daemon looks (/run/lconnect/memory.json)")
    p.set_defaults(fn=cmd_memory_info)

    p = sub.add_parser("config", help="print the config file path or contents")
    p.add_argument("action", choices=["path", "show"])
    p.set_defaults(fn=cmd_config)

    p = sub.add_parser("diag", help="probe hardware directly (stop the daemon first)")
    p.add_argument("--test-pattern", action="store_true", help="draw a test pattern on each LCD")
    p.add_argument("--polls", type=int, default=5, help="how many times to ask the wireless receiver for its device list")
    p.set_defaults(fn=cmd_diag)

    args = ap.parse_args(argv)
    level = logging.WARNING - 10 * args.verbose if args.command != "daemon" else logging.INFO - 10 * args.verbose
    logging.basicConfig(level=max(logging.DEBUG, level), format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    if not getattr(args, "fn", None):
        ap.print_help()
        return
    try:
        args.fn(args)
    except DaemonNotRunning as exc:
        sys.exit(f"{exc}\nStart it with: systemctl --user start lconnect   (or: lconnect daemon)")
