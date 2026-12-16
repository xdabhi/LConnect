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
    svc.panels, svc.rings = {}, {}
    svc.openrgb = FakeBridge()
    svc.cooling_state = {}
    cfg = cfgmod._merge(cfgmod.DEFAULT_CONFIG, {"openrgb": {"devices": ["type:ram"]}})
    svc.cfg = cfg
    targets = svc._lighting_targets(cfg)
    assert [t[1] for t in targets] == [RAM["id"]]
    listed = {d["id"]: d for d in svc.device_list()}
    assert listed[RAM["id"]]["controlled"] and not listed[KBD["id"]]["controlled"]
    assert listed[SCREEN["id"]]["owned_by_lconnect"]
