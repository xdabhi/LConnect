"""Cooling page: fan group rows, per-row curves, and the page itself (offscreen)."""

import copy
import os

import pytest

from lconnect import config as cfgmod
from lconnect.gui import fan_groups as fg

STATUS = {
    "values": {"cpu_temp": 46.0, "gpu_temp": 30.0, "coolant_temp": 31.5},
    "devices": [
        {"id": "aa:01", "type": "wireless", "kind": "h2s", "display": "HydroShift II LCD-S", "is_aio": True,
         "fan_count": 3, "fan_rpm": [0, 0, 0], "pump_rpm": 2543, "cooling": {"fan_pct": 60.0, "pump_pct": 80.0}},
        {"id": "bb:02", "type": "wireless", "kind": "cl", "display": "UNI FAN CL Wireless", "is_aio": False,
         "fan_count": 3, "fan_rpm": [1400, 1462, 0], "cooling": {"fan_pct": 45.0}},
        {"id": "lcd:1", "type": "lcd", "is_aio": True, "wireless_mode": True, "display": "HydroShift (USB)"},
        {"id": "ram", "type": "openrgb", "display": "ENE DRAM"},
    ],
}


def cfg():
    return copy.deepcopy(cfgmod.DEFAULT_CONFIG)


def test_groups_lists_fans_and_pumps():
    g = fg.groups(STATUS)
    assert [(x["dev_id"], x["part"]) for x in g] == [("aa:01", "fans"), ("aa:01", "pump"), ("bb:02", "fans")]
    assert g[0]["name"].endswith("radiator fans") and g[0]["rpm"] is None and g[0]["pct"] == 60.0
    assert g[1]["rpm"] == 2543 and g[1]["pump_rpm_range"] == (1600, 3200) and g[1]["count"] is None
    assert g[2]["rpm"] == 1431 and g[2]["count"] == 3  # average of the fans that report


def test_wired_aio_shows_when_not_in_wireless_mode():
    st = {"devices": [{"id": "lcd:1", "type": "lcd", "is_aio": True, "wireless_mode": False, "display": "H2",
                       "fan_rpm": [900, 0, 0], "pump_rpm": 2600, "cooling": None}]}
    g = fg.groups(st)
    assert [x["part"] for x in g] == ["fans", "pump"]
    assert g[1]["pump_rpm_range"] is None  # the wired pump isn't driven in RPM


def test_texts():
    c = cfg()
    spec = fg.spec_for(c, "bb:02", "fans")
    assert fg.control_text(c, spec) == "Curve · Balanced"
    assert fg.temp_text(c, spec, STATUS["values"]) == "CPU  46°C"
    grp = fg.groups(STATUS)[2]
    assert fg.speed_text(grp, spec) == "1431 RPM · 45%"
    pump = fg.spec_for(c, "aa:01", "pump")
    assert fg.control_text(c, pump) == "Fixed 80%"
    assert fg.control_text(c, {"mode": "hardware"}) == "Hardware"
    assert fg.speed_text({"rpm": None, "pct": None}, {"mode": "hardware"}) == "hardware"
    assert fg.temp_text(c, {"curve": "Coolant", "sensor": ""}, {}) == "Coolant  --"


def test_apply_row_keeps_preset_when_unchanged():
    c = cfg()
    fg.apply_row(c, "bb:02", "fans", mode="curve", sensor="gpu_temp", percent=50, preset="Silent",
                 points=fg.curve_points(c, "Silent"))
    assert c["cooling"]["bb:02"] == {"mode": "curve", "curve": "Silent", "percent": 50, "sensor": "gpu_temp"}
    assert not any(fg.is_custom(n) for n in c["curves"])


def test_apply_row_saves_own_copy_when_edited_and_drops_it_later():
    c = cfg()
    pts = [[30, 25], [70, 100]]
    fg.apply_row(c, "aa:01", "pump", mode="curve", sensor="coolant_temp", percent=80, preset=None, points=pts)
    own = fg.custom_name("aa:01", "pump")
    assert c["cooling"]["aa:01"]["pump"]["curve"] == own
    assert c["curves"][own] == {"sensor": "coolant_temp", "points": [[30.0, 25.0], [70.0, 100.0]]}
    assert own not in fg.presets(c)
    assert "mode" not in c["cooling"]["aa:01"]  # the fans' settings are untouched
    # the daemon reads the copy like any other curve
    assert cfgmod.pump_for(c, "aa:01")["curve"] == own
    fg.apply_row(c, "aa:01", "pump", mode="fixed", sensor="coolant_temp", percent=70, preset="Coolant",
                 points=fg.curve_points(c, "Coolant"))
    assert own not in c["curves"] and c["cooling"]["aa:01"]["pump"]["curve"] == "Coolant"


def test_effective_sensor_and_rpm():
    c = cfg()
    assert fg.effective_sensor(c, {"curve": "Coolant", "sensor": ""}) == "coolant_temp"
    assert fg.effective_sensor(c, {"curve": "Coolant", "sensor": "gpu_temp"}) == "gpu_temp"
    assert fg.pct_to_rpm(50, (1600, 3200)) == 2400
    assert fg.pct_to_rpm(150, (1600, 3200)) == 3200


# --- the page, offscreen ---------------------------------------------------------

@pytest.fixture(scope="module")
def qapp():
    pytest.importorskip("PySide6.QtWidgets")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication(["test"])


class FakeApp:
    def __init__(self):
        self.cfg = cfg()
        self.sensor_sources = ["auto", "hwmon:k10temp/Tctl"]
        self.pushed = 0

    def push_config(self):
        self.pushed += 1


def test_page_table_and_editor(qapp):
    from lconnect.gui.app import CoolingPage

    app = FakeApp()
    page = CoolingPage(app)
    page.on_config()
    page.on_status(STATUS)
    assert page.table.rowCount() == 3
    assert page.table.item(1, 1).text() == "HydroShift II LCD-S · pump"
    assert page.table.item(1, 2).text() == "Fixed 80%"
    assert page.table.item(2, 4).text() == "1431 RPM · 45%"
    assert not page.mb_sync.isEnabled()  # the daemon can't set MB RPM Sync yet

    # pump row: fixed mode shows the slider with its RPM
    page.table.selectRow(1)
    assert page._mode() == "fixed" and page.fixed.value() == 80
    assert "2880 RPM" in page.fixed_lab.text()
    assert page.editor.rpm_range == (1600, 3200)

    # fan row: switch to curve, move the first point with the number fields, apply
    page.table.selectRow(2)
    assert page._mode() == "curve" and page.preset.currentData() == "Balanced"
    page.editor._select(0)
    page.pt_duty.setValue(40)
    assert page.preset.currentText() == "Custom"
    idx = page.sensor.findData("gpu_temp")
    page.sensor.setCurrentIndex(idx)
    page._apply()
    own = fg.custom_name("bb:02", "fans")
    assert app.pushed == 1
    assert app.cfg["cooling"]["bb:02"]["curve"] == own
    assert app.cfg["curves"][own]["points"][0] == [30.0, 40.0]
    assert app.cfg["cooling"]["bb:02"]["sensor"] == "gpu_temp"
    assert page.table.item(2, 2).text() == "Curve · Custom"
    assert page.table.item(2, 3).text() == "GPU  30°C"

    # Default puts the editor back to the built-in curve; nothing is applied yet
    page._default()
    assert page.preset.currentData() == "Balanced" and app.pushed == 1
    page._apply()
    assert own not in app.cfg["curves"]

    # a group disappearing keeps the selection on the same group
    st = copy.deepcopy(STATUS)
    del st["devices"][0]
    page.on_status(st)
    assert page.table.rowCount() == 1 and page._current()["dev_id"] == "bb:02"


def test_editor_point_selection(qapp):
    from lconnect.gui.widgets import CurveEditor

    e = CurveEditor()
    seen = []
    e.point_selected.connect(seen.append)
    e.set_points([[30, 30], [60, 60], [80, 100]])
    e._select(1)
    e.set_point(1, 85, 70)  # moves past the last point: re-sorted, still selected
    assert e.points == [[30, 30], [80, 100], [85, 70]] and e.selected == 2
    assert seen[-1] == 2
