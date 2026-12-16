from lconnect import config as cfgmod
from lconnect.openrgb_bridge import is_lconnect_owned, is_selected, selector_matches

RAM = {"id": "openrgb:Corsair Vengeance Pro RGB", "name": "Corsair Vengeance Pro RGB", "type_name": "dram"}
KBD = {"id": "openrgb:Corsair K70", "name": "Corsair K70", "type_name": "keyboard"}
SCREEN = {"id": "openrgb:Lian Li Universal Screen", "name": "Lian Li Universal Screen", "type_name": "ledstrip"}


def test_nothing_selected_by_default(monkeypatch):
    monkeypatch.delenv("LCONNECT_OPENRGB_DEVICES", raising=False)
    sel = cfgmod.openrgb_selectors(cfgmod.DEFAULT_CONFIG)
    assert sel == []
    assert not is_selected(RAM, sel)


def test_type_selector_and_ram_alias():
    assert selector_matches("type:dram", RAM)
    assert selector_matches("type:RAM", RAM)
    assert not selector_matches("type:ram", KBD)
    assert is_selected(RAM, ["type:ram"]) and not is_selected(KBD, ["type:ram"])


def test_id_and_name_selectors():
    assert is_selected(KBD, ["openrgb:corsair k70"])
    assert is_selected(KBD, ["Corsair K70"])
    assert not is_selected(KBD, ["Corsair"])  # exact names only


def test_lconnect_owned_device_is_never_selected():
    assert is_lconnect_owned(SCREEN["name"])
    assert not is_selected(SCREEN, ["type:ledstrip", SCREEN["id"]])


def test_env_fallback_and_config_precedence(monkeypatch):
    monkeypatch.setenv("LCONNECT_OPENRGB_DEVICES", '["type:ram", "Corsair K70"]')
    cfg = cfgmod._merge(cfgmod.DEFAULT_CONFIG, {})
    assert cfgmod.openrgb_selectors(cfg) == ["type:ram", "Corsair K70"]
    cfg = cfgmod._merge(cfgmod.DEFAULT_CONFIG, {"openrgb": {"devices": ["type:keyboard"]}})
    assert cfgmod.openrgb_selectors(cfg) == ["type:keyboard"]
    monkeypatch.setenv("LCONNECT_OPENRGB_DEVICES", "type:ram, type:gpu")
    assert cfgmod.openrgb_selectors(cfgmod._merge(cfgmod.DEFAULT_CONFIG, {})) == ["type:ram", "type:gpu"]


def test_service_only_targets_selected_openrgb_devices(monkeypatch):
    from lconnect import service

    class FakeBridge:
        client = None
        error = None
        host, port = "127.0.0.1", 6742

        def devices(self):
            return [dict(d, type=d["type_name"], zones=[8], leds=8) for d in (RAM, KBD, SCREEN)]

        def disconnect(self):
            pass

    monkeypatch.setattr(service, "OpenRGBBridge", FakeBridge)
    monkeypatch.setattr(service, "IpcServer", lambda *_: None)
    svc = service.Service.__new__(service.Service)
    svc.wireless = None
    svc.panels, svc.rings, svc.coolers = {}, {}, {}
    svc.openrgb = FakeBridge()
    svc.cooling_state = {}
    cfg = cfgmod._merge(cfgmod.DEFAULT_CONFIG, {"openrgb": {"devices": ["type:ram"]}})
    svc.cfg = cfg
    targets = svc._lighting_targets(cfg)
    assert [t[1] for t in targets] == [RAM["id"]]
    listed = {d["id"]: d for d in svc.device_list()}
    assert listed[RAM["id"]]["controlled"] and not listed[KBD["id"]]["controlled"]
    assert listed[SCREEN["id"]]["owned_by_lconnect"]


def test_ram_sticks_with_one_name_get_their_own_ids(monkeypatch):
    """Two sticks of a kit share one OpenRGB name; each must get its own colors."""
    from types import SimpleNamespace

    from lconnect import openrgb_bridge as ob

    assert ob.unique_labels(["ENE DRAM", "K70", "ENE DRAM", "ENE DRAM"]) == ["ENE DRAM", "K70", "ENE DRAM #2", "ENE DRAM #3"]

    class FakeDev:
        def __init__(self, name):
            self.name = name
            self.type = SimpleNamespace(name="DRAM")
            self.leds = [0] * 8
            self.zones = [SimpleNamespace(leds=[0] * 8)]
            self.modes = [SimpleNamespace(name="Direct")]
            self.mode = None
            self.colors = None

        def set_mode(self, mode):
            self.mode = mode

        def set_colors(self, colors, fast=False):
            self.colors = colors

    left, right = FakeDev("ENE DRAM"), FakeDev("ENE DRAM")
    bridge = ob.OpenRGBBridge()
    bridge.client = SimpleNamespace(devices=[left, right])
    monkeypatch.setattr(ob, "RGBColor", lambda r, g, b: (r, g, b))

    devs = bridge.devices()
    assert [d["id"] for d in devs] == ["openrgb:ENE DRAM", "openrgb:ENE DRAM #2"]
    assert all(is_selected(d, ["type:ram"]) for d in devs)

    bridge.show("openrgb:ENE DRAM #2", [(255, 255, 255)] * 8)
    assert right.mode == "direct" and right.colors == [(255, 255, 255)] * 8
    assert left.colors is None
    bridge.show("openrgb:ENE DRAM", [(255, 0, 0)] * 8)
    assert left.colors == [(255, 0, 0)] * 8 and right.colors == [(255, 255, 255)] * 8
