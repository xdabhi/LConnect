"""LConnect control panel (PySide6)."""

from __future__ import annotations

import copy
import os
import shutil
import subprocess
import sys

from PIL.ImageQt import ImageQt
from PySide6.QtCore import QEvent, QSize, Qt, QTimer
from PySide6.QtGui import QAction, QIcon, QPixmap
from PySide6.QtWidgets import (
    QAbstractItemView,
    QApplication,
    QButtonGroup,
    QCheckBox,
    QComboBox,
    QFileDialog,
    QFormLayout,
    QGridLayout,
    QHBoxLayout,
    QHeaderView,
    QInputDialog,
    QLabel,
    QLineEdit,
    QListWidget,
    QListWidgetItem,
    QMainWindow,
    QMessageBox,
    QPushButton,
    QRadioButton,
    QScrollArea,
    QSizePolicy,
    QSlider,
    QSpinBox,
    QStackedWidget,
    QSystemTrayIcon,
    QTableWidget,
    QTableWidgetItem,
    QMenu,
    QVBoxLayout,
    QWidget,
)

from .. import __version__, effects, layout, render
from .. import config as cfgmod
from ..ipc import DaemonNotRunning, IpcClient
from ..openrgb_bridge import selector_matches
from ..sensors import METRICS
from . import fan_groups as fg
from . import theme
from .layout_editor import LayoutEditor
from ..devices import thermalright as tr
from .widgets import Card, ColorButton, CurveEditor, LedPreview, Mc3Preview, StatTile, SwatchButton, ToggleSwitch


def slider(lo: int, hi: int, value: int) -> QSlider:
    s = QSlider(Qt.Horizontal)
    s.setRange(lo, hi)
    s.setValue(value)
    return s


def labeled_slider(lo, hi, value, suffix="%"):
    w = QWidget()
    lay = QHBoxLayout(w)
    lay.setContentsMargins(0, 0, 0, 0)
    s = slider(lo, hi, value)
    lab = QLabel(f"{value}{suffix}")
    lab.setMinimumWidth(48)
    s.valueChanged.connect(lambda v: lab.setText(f"{v}{suffix}"))
    lay.addWidget(s)
    lay.addWidget(lab)
    return w, s


class Page(QWidget):
    title = ""

    def __init__(self, app: "MainWindow") -> None:
        super().__init__()
        self.setObjectName("page")
        self.app = app
        outer = QVBoxLayout(self)
        outer.setContentsMargins(28, 22, 28, 22)
        head = QLabel(self.title)
        head.setObjectName("h1")
        outer.addWidget(head)
        self.body = QVBoxLayout()
        self.body.setSpacing(14)
        outer.addLayout(self.body, 1)

    def on_status(self, status: dict) -> None:
        pass

    def on_config(self) -> None:
        pass


# ---------------------------------------------------------------------------
class OverviewPage(Page):
    title = "Overview"

    def __init__(self, app) -> None:
        super().__init__(app)
        grid = QGridLayout()
        grid.setSpacing(12)
        self.tiles = {}
        for i, m in enumerate(["cpu_temp", "gpu_temp", "coolant_temp", "pump_rpm", "cpu_load", "gpu_load", "ram_used", "cpu_freq"]):
            label, unit = METRICS[m]
            t = StatTile(label, unit)
            self.tiles[m] = t
            grid.addWidget(t, i // 4, i % 4)
        self.body.addLayout(grid)
        self.devices = Card("Devices")
        self.dev_list = QLabel("Waiting for the daemon…")
        self.dev_list.setTextFormat(Qt.RichText)
        self.dev_list.setWordWrap(True)
        self.devices.body.addWidget(self.dev_list)
        self.body.addWidget(self.devices)
        self.body.addStretch()
        self._last_status: dict | None = None
        if theme.manager():
            theme.manager().changed.connect(lambda _name: self._last_status is not None and self.on_status(self._last_status))

    def on_status(self, st: dict) -> None:
        self._last_status = st
        t = theme.tokens()
        muted, warning, error = t["muted"], t["warning"], t["error"]
        v = st.get("values", {})
        for m, t in self.tiles.items():
            t.set(v.get(m))
        rows = []
        w = st.get("wireless", {})
        for d in st.get("devices", []):
            bits = []
            if d.get("rpm_sync"):
                bits.append(f"<span style='color:{warning}'>fans follow the motherboard (MB RPM Sync on)</span>")
            elif d.get("fan_rpm"):
                bits.append("fans " + " / ".join(str(r) for r in d["fan_rpm"]) + " RPM")
            if d.get("pump_rpm"):
                bits.append(f"pump {d['pump_rpm']} RPM")
            if d.get("coolant_temp"):
                bits.append(f"liquid {d['coolant_temp']} °C")
            if d["type"] == "lcd":
                bits.append(f"{d['width']}×{d['height']} · {d.get('fps', 0)} fps · fw {d.get('firmware') or '?'}")
            if d["type"] == "openrgb":
                bits.append(f"{d['leds']} LEDs via OpenRGB")
                if not d.get("controlled"):
                    bits.append("not controlled (pick it in Settings)")
            if d["type"] == "thermalright":
                bits.append(f"RAM cooler · model byte {d.get('pm')} ({d.get('identified')})")
            kind = {"wireless": "Wireless", "lcd": "LCD", "ledring": "ARGB", "openrgb": "OpenRGB",
                    "thermalright": "Thermalright"}.get(d["type"], d["type"])
            rows.append(f"<p><b>{d['display']}</b> <span style='color:{muted}'>· {kind} · {' · '.join(bits)}</span></p>")
        if w.get("present"):
            rows.insert(0, f"<p style='color:{muted}'>Wireless dongle: master {w['master']}, channel {w['channel']}</p>")
            for u in w.get("unbound", []):
                rows.append(f"<p style='color:{warning}'>{u['name']} {u['id']} is bound to another dongle ({u['master']}). Pair it once in L-Connect 3 to control it here.</p>")
        o = st.get("openrgb", {})
        if not o.get("connected") and o.get("error"):
            rows.append(f"<p style='color:{muted}'>{o['error']}</p>")
        for e in st.get("errors", {}).values():
            rows.append(f"<p style='color:{error}'>⚠ {e}</p>")
        self.dev_list.setText("".join(rows) or "No Lian Li devices found. Check the USB cables and udev rules (see README).")


# ---------------------------------------------------------------------------
class CoolingPage(Page):
    """Fan groups in a table, and a speed profile editor for the selected group."""

    title = "Cooling"
    COLUMNS = ["#", "Group", "Control", "Temperature", "Speed", "Fans"]
    MODES = ["curve", "fixed", "hardware"]

    def __init__(self, app) -> None:
        super().__init__(app)
        self._groups: list[dict] = []
        self._keys: list[tuple[str, str]] = []
        self._values: dict = {}
        self._loading = False

        # --- fan groups ---------------------------------------------------
        gc = Card("Fan groups")
        head = QHBoxLayout()
        head.addWidget(gc.title)
        head.addStretch()
        self.mb_sync = ToggleSwitch(False)
        self.mb_sync.setEnabled(False)
        self.mb_sync_label = QLabel("MB RPM Sync")
        self.mb_sync_label.setEnabled(False)
        tip = ("Letting the motherboard's fan header set the speed isn't supported on Linux yet, "
               "so LConnect always sets the speed itself.")
        for w in (self.mb_sync, self.mb_sync_label):
            w.setToolTip(tip)
        head.addWidget(self.mb_sync_label)
        head.addWidget(self.mb_sync)
        gc.layout().removeWidget(gc.title)
        gc.layout().insertLayout(0, head)
        self.mb_note = QLabel(self.MB_NOTE_OFF)
        self.mb_note.setObjectName("muted")
        self.mb_note.setAlignment(Qt.AlignRight)
        self.mb_note.setWordWrap(True)
        gc.body.addWidget(self.mb_note)

        self.table = QTableWidget(0, len(self.COLUMNS))
        self.table.setHorizontalHeaderLabels(self.COLUMNS)
        self.table.verticalHeader().setVisible(False)
        self.table.setSelectionBehavior(QAbstractItemView.SelectRows)
        self.table.setSelectionMode(QAbstractItemView.SingleSelection)
        self.table.setEditTriggers(QAbstractItemView.NoEditTriggers)
        self.table.setFocusPolicy(Qt.NoFocus)
        self.table.setShowGrid(False)
        self.table.setWordWrap(False)
        hdr = self.table.horizontalHeader()
        hdr.setHighlightSections(False)
        hdr.setDefaultAlignment(Qt.AlignLeft | Qt.AlignVCenter)
        for col, mode in enumerate([QHeaderView.ResizeToContents, QHeaderView.Stretch, QHeaderView.ResizeToContents,
                                    QHeaderView.ResizeToContents, QHeaderView.ResizeToContents,
                                    QHeaderView.ResizeToContents]):
            hdr.setSectionResizeMode(col, mode)
        self.table.verticalHeader().setDefaultSectionSize(36)
        self.table.itemSelectionChanged.connect(self._row_changed)
        gc.body.addWidget(self.table)
        self.empty = QLabel("No fan groups found. Wireless fans, wireless AIOs and HydroShift II pumps show up here.")
        self.empty.setObjectName("muted")
        gc.body.addWidget(self.empty)
        self.body.addWidget(gc)

        # --- speed profile -----------------------------------------------
        self.prof = Card("Speed profile")
        top = QHBoxLayout()
        self.mode_btns = []
        group = QButtonGroup(self)
        for i, label in enumerate(["Curve", "Fixed speed", "Hardware default"]):
            b = QRadioButton(label)
            group.addButton(b, i)
            self.mode_btns.append(b)
            top.addWidget(b)
        group.idToggled.connect(self._mode_toggled)
        top.addSpacing(24)
        top.addStretch()
        top.addWidget(QLabel("Temperature"))
        self.sensor = QComboBox()
        self.sensor.setMinimumWidth(150)
        self.sensor.currentIndexChanged.connect(self._sensor_changed)
        top.addWidget(self.sensor)
        self.prof.body.addLayout(top)

        # curve controls: preset, selected point, default
        self.curve_row = QWidget()
        cr = QHBoxLayout(self.curve_row)
        cr.setContentsMargins(0, 4, 0, 0)
        cr.addWidget(QLabel("Preset"))
        self.preset = QComboBox()
        self.preset.setMinimumWidth(140)
        self.preset.activated.connect(self._preset_picked)
        cr.addWidget(self.preset)
        self.save_preset = QPushButton("Save as preset…")
        self.save_preset.clicked.connect(self._save_preset)
        cr.addWidget(self.save_preset)
        self.del_preset = QPushButton("Delete preset")
        self.del_preset.clicked.connect(self._delete_preset)
        cr.addWidget(self.del_preset)
        cr.addStretch()
        cr.addWidget(QLabel("Point"))
        self.pt_temp = QSpinBox()
        self.pt_temp.setRange(int(CurveEditor.T_MIN), int(CurveEditor.T_MAX))
        self.pt_temp.setSuffix(" °C")
        self.pt_duty = QSpinBox()
        self.pt_duty.setRange(0, 100)
        self.pt_duty.setSuffix(" %")
        self.pt_rpm = QLabel()
        self.pt_rpm.setObjectName("muted")
        for s in (self.pt_temp, self.pt_duty):
            s.setMinimumWidth(84)
            s.valueChanged.connect(self._point_edited)
            cr.addWidget(s)
        cr.addWidget(self.pt_rpm)
        self.prof.body.addWidget(self.curve_row)

        # fixed speed
        self.fixed_row = QWidget()
        fr = QHBoxLayout(self.fixed_row)
        fr.setContentsMargins(0, 4, 0, 0)
        fr.addWidget(QLabel("Speed"))
        self.fixed = slider(0, 100, 50)
        self.fixed_lab = QLabel()
        self.fixed_lab.setMinimumWidth(130)
        self.fixed.valueChanged.connect(self._fixed_changed)
        fr.addWidget(self.fixed, 1)
        fr.addWidget(self.fixed_lab)
        self.prof.body.addWidget(self.fixed_row)

        self.hw_note = QLabel("LConnect leaves this group alone: the fan controller or the motherboard sets its speed.")
        self.hw_note.setObjectName("muted")
        self.hw_note.setWordWrap(True)
        self.prof.body.addWidget(self.hw_note)

        self.editor = CurveEditor()
        self.editor.changed.connect(self._curve_edited)
        self.editor.point_selected.connect(self._point_selected)
        self.prof.body.addWidget(self.editor, 1)

        bottom = QHBoxLayout()
        self.hint = QLabel("Click a point to select it · drag to move · double-click to add · right-click to remove")
        self.hint.setObjectName("muted")
        bottom.addWidget(self.hint)
        bottom.addStretch(1)
        default = QPushButton("Default")
        default.setToolTip("Put this group back to LConnect's default settings (not applied until you press Apply)")
        default.clicked.connect(self._default)
        bottom.addWidget(default)
        self.apply_btn = QPushButton("Apply")
        self.apply_btn.setObjectName("primary")
        self.apply_btn.clicked.connect(self._apply)
        bottom.addWidget(self.apply_btn)
        self.prof.body.addLayout(bottom)
        self.body.addWidget(self.prof, 1)

        self._custom = False  # editor holds the row's own points rather than a preset's
        self._load_row(-1)

    # --- helpers -----------------------------------------------------------
    def _current(self) -> dict | None:
        rows = self.table.selectionModel().selectedRows()
        r = rows[0].row() if rows else -1
        return self._groups[r] if 0 <= r < len(self._groups) else None

    def _mode(self) -> str:
        i = max(0, next((k for k, b in enumerate(self.mode_btns) if b.isChecked()), 0))
        return self.MODES[i]

    def _sensor_choices(self) -> list[str]:
        return fg.BASE_SENSORS + [s for s in self.app.sensor_sources if s.startswith("hwmon:")]

    def _fill_sensors(self, key: str) -> None:
        self.sensor.blockSignals(True)
        self.sensor.clear()
        for k in self._sensor_choices():
            self.sensor.addItem(fg.sensor_label(k) if k in fg.SENSOR_LABELS else k, k)
        i = self.sensor.findData(key)
        if i < 0:
            self.sensor.addItem(key, key)
            i = self.sensor.count() - 1
        self.sensor.setCurrentIndex(i)
        self.sensor.blockSignals(False)

    def _fill_presets(self, current: str | None) -> None:
        self.preset.blockSignals(True)
        self.preset.clear()
        if current is None:
            self.preset.addItem("Custom", None)
        for name in fg.presets(self.app.cfg):
            self.preset.addItem(name, name)
        i = self.preset.findData(current) if current is not None else 0
        self.preset.setCurrentIndex(max(0, i))
        self.preset.blockSignals(False)
        self.del_preset.setEnabled(current is not None and current not in cfgmod.DEFAULT_CURVES)

    def _rpm_range(self) -> tuple[int, int] | None:
        g = self._current()
        return g.get("pump_rpm_range") if g else None

    def _rpm_suffix(self, pct: float) -> str:
        rng = self._rpm_range()
        return f"≈ {fg.pct_to_rpm(pct, rng)} RPM" if rng else ""

    def _update_visibility(self) -> None:
        mode = self._mode()
        has = self._current() is not None
        self.curve_row.setVisible(mode == "curve")
        self.fixed_row.setVisible(mode == "fixed")
        self.hw_note.setVisible(mode == "hardware")
        self.hint.setVisible(mode == "curve")
        self.editor.setEnabled(has and mode != "hardware")
        self.editor.set_fixed(self.fixed.value() if mode == "fixed" else None)
        self.sensor.setEnabled(has and mode == "curve")

    # --- config / status ------------------------------------------------------
    def on_config(self) -> None:
        self._load_row(self._row())

    def _row(self) -> int:
        rows = self.table.selectionModel().selectedRows()
        return rows[0].row() if rows else -1

    MB_NOTE_OFF = "MB RPM Sync isn't supported on Linux yet, so LConnect always sets the speed."
    MB_NOTE_ON = ("MB RPM Sync is on for {names}: those fans follow the motherboard and ignore the speed "
                  "set here. LConnect can't switch it off yet, so turn it off once in L-Connect 3 on Windows.")

    def on_status(self, st: dict) -> None:
        self._values = st.get("values", {})
        synced = [d.get("display") or d.get("name", "?") for d in st.get("devices", []) if d.get("rpm_sync")]
        self.mb_sync.setChecked(bool(synced))
        self.mb_note.setText(self.MB_NOTE_ON.format(names=", ".join(synced)) if synced else self.MB_NOTE_OFF)
        self.mb_note.setObjectName("warning" if synced else "muted")
        self.mb_note.style().unpolish(self.mb_note)
        self.mb_note.style().polish(self.mb_note)
        groups = fg.groups(st)
        keys = [(g["dev_id"], g["part"]) for g in groups]
        self._groups = groups
        if keys != self._keys:
            prev = self._keys[self._row()] if 0 <= self._row() < len(self._keys) else None
            self._keys = keys
            self.table.blockSignals(True)
            self.table.setRowCount(len(groups))
            self.table.blockSignals(False)
            self._fill_table()
            row = keys.index(prev) if prev in keys else (0 if keys else -1)
            if row >= 0:
                self.table.selectRow(row)
            self._load_row(row)
        else:
            self._fill_table()
        self.table.setVisible(bool(groups))
        self.empty.setVisible(not groups)
        rows = max(1, len(groups))
        self.table.setFixedHeight(self.table.horizontalHeader().sizeHint().height() + 36 * rows + 4)
        g = self._current()
        if g:
            self.editor.set_current(self._values.get(self.sensor.currentData() or "cpu_temp"))

    def _fill_table(self) -> None:
        cfg = self.app.cfg
        for r, g in enumerate(self._groups):
            spec = fg.spec_for(cfg, g["dev_id"], g["part"])
            cells = [
                str(r + 1),
                g["name"],
                fg.control_text(cfg, spec),
                fg.temp_text(cfg, spec, self._values),
                fg.speed_text(g, spec),
                "Pump" if g["part"] == "pump" else str(g["count"]),
            ]
            for c, text in enumerate(cells):
                item = self.table.item(r, c)
                if item is None:
                    item = QTableWidgetItem()
                    self.table.setItem(r, c, item)
                if item.text() != text:
                    item.setText(text)

    # --- editor -----------------------------------------------------------------
    def _row_changed(self) -> None:
        self._load_row(self._row())

    def _load_row(self, row: int) -> None:
        g = self._groups[row] if 0 <= row < len(self._groups) else None
        self.prof.setEnabled(g is not None)
        if g is None:
            self.prof.title.setText("Speed profile")
            self.editor.set_rpm_range(None)
            self._update_visibility()
            return
        self._show_spec(g, fg.spec_for(self.app.cfg, g["dev_id"], g["part"]))

    def _show_spec(self, g: dict, spec: dict) -> None:
        cfg = self.app.cfg
        self._loading = True
        self.prof.title.setText(f"Speed profile · {g['name']}")
        self.mode_btns[self.MODES.index(spec.get("mode", "curve")) if spec.get("mode") in self.MODES else 0].setChecked(True)
        self._fill_sensors(fg.effective_sensor(cfg, spec))
        self._sensor_changed(0)
        curve = spec.get("curve", "")
        self._custom = fg.is_custom(curve)
        self._fill_presets(None if self._custom else curve)
        self.editor.set_rpm_range(g.get("pump_rpm_range"))
        self.editor.set_points(fg.curve_points(cfg, curve))
        self.fixed.setValue(int(spec.get("percent", 50)))
        self._fixed_changed(self.fixed.value())
        self._loading = False
        self._update_visibility()
        self._point_selected(-1)

    def _mode_toggled(self, _id: int, on: bool) -> None:
        if on:
            self._update_visibility()

    def _sensor_changed(self, _i: int) -> None:
        self.editor.set_current(self._values.get(self.sensor.currentData() or "cpu_temp"))

    def _fixed_changed(self, v: int) -> None:
        extra = self._rpm_suffix(v)
        self.fixed_lab.setText(f"{v}%" + (f"  ({extra})" if extra else ""))
        if self._mode() == "fixed":
            self.editor.set_fixed(v)

    def _preset_picked(self, _i: int) -> None:
        name = self.preset.currentData()
        if name is None:
            return
        self._custom = False
        self.editor.set_points(fg.curve_points(self.app.cfg, name))
        # a preset brings its own temperature source
        sensor = self.app.cfg.get("curves", {}).get(name, {}).get("sensor")
        if sensor:
            self._fill_sensors(sensor)
            self._sensor_changed(0)
        self._fill_presets(name)

    def _curve_edited(self, _pts) -> None:
        if not self._custom:
            self._custom = True
            self._fill_presets(None)
        self._point_selected(self.editor.selected)

    def _point_selected(self, i: int) -> None:
        on = 0 <= i < len(self.editor.points)
        for s in (self.pt_temp, self.pt_duty):
            s.setEnabled(on)
            s.blockSignals(True)
        if on:
            t, d = self.editor.points[i]
            self.pt_temp.setValue(int(t))
            self.pt_duty.setValue(int(d))
            self.pt_rpm.setText(self._rpm_suffix(d))
        else:
            self.pt_rpm.setText("")
        for s in (self.pt_temp, self.pt_duty):
            s.blockSignals(False)

    def _point_edited(self, _v: int) -> None:
        i = self.editor.selected
        if i >= 0:
            self.editor.set_point(i, self.pt_temp.value(), self.pt_duty.value())

    def _default(self) -> None:
        g = self._current()
        if g:
            self._show_spec(g, fg.default_spec(g["part"]))

    def _save_preset(self) -> None:
        name, ok = QInputDialog.getText(self, "Save as preset", "Name:")
        name = name.strip()
        if not ok or not name:
            return
        if fg.is_custom(name):
            QMessageBox.warning(self, "LConnect", "Pick a name that doesn't start with \"custom:\".")
            return
        self.app.cfg.setdefault("curves", {})[name] = {
            "sensor": self.sensor.currentData() or "cpu_temp",
            "points": [list(p) for p in self.editor.points],
        }
        self.app.push_config()
        self._custom = False
        self._fill_presets(name)

    def _delete_preset(self) -> None:
        name = self.preset.currentData()
        if not name or name in cfgmod.DEFAULT_CURVES:
            return
        users = [k for k, v in self.app.cfg.get("cooling", {}).items()
                 if v.get("curve") == name or (v.get("pump") or {}).get("curve") == name]
        if users:
            QMessageBox.information(self, "LConnect", f"“{name}” is still used by {len(users)} group(s). "
                                    "Pick another preset for them first.")
            return
        del self.app.cfg["curves"][name]
        self.app.push_config()
        self._custom = True
        self._fill_presets(None)

    def _apply(self) -> None:
        g = self._current()
        if not g:
            return
        fg.apply_row(
            self.app.cfg, g["dev_id"], g["part"],
            mode=self._mode(),
            sensor=self.sensor.currentData() or "cpu_temp",
            percent=self.fixed.value(),
            preset=None if self._custom else self.preset.currentData(),
            points=self.editor.points,
        )
        self.app.push_config()
        self._fill_table()


# ---------------------------------------------------------------------------
class LightingPage(Page):
    title = "Lighting"

    def __init__(self, app) -> None:
        super().__init__(app)
        row = QHBoxLayout()
        self.targets = QListWidget()
        self.targets.setFixedWidth(280)
        self.targets.currentRowChanged.connect(self._load)
        row.addWidget(self.targets)
        right = QVBoxLayout()
        card = Card("Effect")
        f = QFormLayout()
        self.follow = QCheckBox("Use the global effect")
        self.follow.toggled.connect(self._follow_toggled)
        self.effect = QComboBox()
        for key, label in effects.EFFECTS.items():
            self.effect.addItem(label, key)
        self.effect.addItem("Don't control", "none")
        self.colors_row = QHBoxLayout()
        self.color_buttons: list[ColorButton] = []
        add = QPushButton("+")
        add.setFixedSize(32, 28)
        add.setStyleSheet("padding: 0; font-size: 16px;")
        add.clicked.connect(lambda: self._add_color("#ffffff"))
        rm = QPushButton("−")
        rm.setFixedSize(32, 28)
        rm.setStyleSheet("padding: 0; font-size: 16px;")
        rm.clicked.connect(self._remove_color)
        self.colors_box = QHBoxLayout()
        self.colors_row.addLayout(self.colors_box)
        self.colors_row.addWidget(add)
        self.colors_row.addWidget(rm)
        self.colors_row.addStretch()
        sw, self.speed = labeled_slider(1, 100, 50, "")
        bw, self.brightness = labeled_slider(0, 100, 100)
        self.direction = QComboBox()
        self.direction.addItem("Clockwise", "cw")
        self.direction.addItem("Counter-clockwise", "ccw")
        f.addRow("", self.follow)
        f.addRow("Effect", self.effect)
        f.addRow("Colours", self.colors_row)
        f.addRow("Speed", sw)
        f.addRow("Brightness", bw)
        f.addRow("Direction", self.direction)
        card.body.addLayout(f)
        self.preview = LedPreview()
        card.body.addWidget(self.preview)
        right.addWidget(card)
        btns = QHBoxLayout()
        btns.addStretch()
        self.apply_all = QPushButton("Apply to all devices")
        self.apply_all.clicked.connect(lambda: self._apply(everything=True))
        apply = QPushButton("Apply")
        apply.setObjectName("primary")
        apply.clicked.connect(lambda: self._apply(everything=False))
        btns.addWidget(self.apply_all)
        btns.addWidget(apply)
        right.addLayout(btns)
        right.addStretch()
        row.addLayout(right, 1)
        self.body.addLayout(row, 1)
        for wdg in (self.effect, self.direction):
            wdg.currentIndexChanged.connect(self._update_preview)
        for s in (self.speed, self.brightness):
            s.valueChanged.connect(self._update_preview)
        self._targets: list[tuple[str, list[int]]] = []

    def on_status(self, st: dict) -> None:
        targets = [("*", [24, 24, 24])]
        labels = ["All devices (global)"]
        for d in st.get("devices", []):
            zones = d.get("zones")
            if not zones or (d["type"] == "openrgb" and not d.get("controlled")):
                continue
            targets.append((d["id"], zones))
            kind = {"wireless": "wireless", "lcd": "AIO ring", "ledring": "ARGB", "openrgb": "OpenRGB"}.get(d["type"], d["type"])
            labels.append(f"{d['display']}  ·  {kind}")
        if targets != self._targets:
            cur = max(0, self.targets.currentRow())
            self._targets = targets
            self.targets.blockSignals(True)
            self.targets.clear()
            self.targets.addItems(labels)
            self.targets.blockSignals(False)
            self.targets.setCurrentRow(min(cur, len(targets) - 1))
            self._load(self.targets.currentRow())

    def _set_colors(self, colors: list[str]) -> None:
        for b in self.color_buttons:
            self.colors_box.removeWidget(b)
            b.hide()
            b.deleteLater()
        self.color_buttons = []
        for c in colors[:6] or ["#ff0000"]:
            self._add_color(c)

    def _add_color(self, c: str) -> None:
        if len(self.color_buttons) >= 6:
            return
        b = ColorButton(c)
        b.changed.connect(self._update_preview)
        self.color_buttons.append(b)
        self.colors_box.addWidget(b)
        self._update_preview()

    def _remove_color(self) -> None:
        if len(self.color_buttons) > 1:
            b = self.color_buttons.pop()
            self.colors_box.removeWidget(b)
            b.hide()
            b.deleteLater()
            self._update_preview()

    def _load(self, row: int) -> None:
        if row < 0 or row >= len(self._targets):
            return
        dev_id, zones = self._targets[row]
        light = self.app.cfg.get("lighting", {})
        own = dev_id in light
        spec = light.get(dev_id) or light.get("*") or {"effect": "static", "colors": ["#ffffff"]}
        self.follow.blockSignals(True)
        self.follow.setVisible(dev_id != "*")
        self.follow.setChecked(not own and dev_id != "*")
        self.follow.blockSignals(False)
        self._show_spec(spec)
        self.preview.set(self.spec(), zones)

    def _show_spec(self, spec: dict) -> None:
        i = self.effect.findData(spec.get("effect", "static"))
        self.effect.setCurrentIndex(max(0, i))
        self._set_colors(spec.get("colors") or ["#ff0000"])
        self.speed.setValue(int(spec.get("speed", 50)))
        self.brightness.setValue(int(spec.get("brightness", 100)))
        self.direction.setCurrentIndex(max(0, self.direction.findData(spec.get("direction", "cw"))))

    def _follow_toggled(self, on: bool) -> None:
        if on:
            self._show_spec(self.app.cfg.get("lighting", {}).get("*") or {})

    def spec(self) -> dict:
        return {
            "effect": self.effect.currentData(),
            "colors": [b.color for b in self.color_buttons],
            "speed": self.speed.value(),
            "brightness": self.brightness.value(),
            "direction": self.direction.currentData(),
        }

    def _update_preview(self, *_):
        row = self.targets.currentRow()
        zones = self._targets[row][1] if 0 <= row < len(self._targets) else [24]
        self.preview.set(self.spec(), zones)

    def _apply(self, everything: bool) -> None:
        light = self.app.cfg.setdefault("lighting", {})
        row = self.targets.currentRow()
        dev_id = self._targets[row][0] if row >= 0 else "*"
        if everything:
            light.clear()
            light["*"] = self.spec()
        elif dev_id != "*" and self.follow.isChecked():
            light.pop(dev_id, None)
        else:
            light[dev_id] = self.spec()
        self.app.push_config()


# ---------------------------------------------------------------------------
class ScreensPage(Page):
    title = "Screens"

    def __init__(self, app) -> None:
        super().__init__(app)
        row = QHBoxLayout()
        self.targets = QListWidget()
        self.targets.setFixedWidth(260)
        self.targets.currentRowChanged.connect(self._load)
        row.addWidget(self.targets)
        right = QVBoxLayout()
        card = Card("Content")
        f = QFormLayout()
        self.mode = QComboBox()
        for k, v in render.MODES.items():
            self.mode.addItem(v, k)
        self.path = QLineEdit()
        browse = QPushButton("Browse…")
        browse.clicked.connect(self._browse)
        prow = QHBoxLayout()
        prow.addWidget(self.path, 1)
        prow.addWidget(browse)
        self.text = QLineEdit()
        self.metrics = QListWidget()
        self.metrics.setSelectionMode(QAbstractItemView.NoSelection)
        self.metrics.setMaximumHeight(130)
        for key, (label, unit) in METRICS.items():
            it = QListWidgetItem(f"{label} ({unit})")
            it.setData(Qt.UserRole, key)
            it.setFlags(it.flags() | Qt.ItemIsUserCheckable)
            it.setCheckState(Qt.Unchecked)
            self.metrics.addItem(it)
        crow = QHBoxLayout()
        self.accent = ColorButton("#00d1ff")
        self.background = ColorButton("#05070c")
        crow.addWidget(QLabel("Accent"))
        crow.addWidget(self.accent)
        crow.addWidget(QLabel("Background"))
        crow.addWidget(self.background)
        crow.addStretch()
        bw, self.bright = labeled_slider(0, 100, 80)
        self.rotation = QComboBox()
        for r in (0, 90, 180, 270):
            self.rotation.addItem(f"{r}°", r)
        self.fps = QSpinBox()
        self.fps.setRange(1, 60)
        self.fps.setValue(24)
        self.content_form = f
        self.path_row = prow
        self.text_row = self.text
        f.addRow("Show", self.mode)
        f.addRow("File", prow)
        f.addRow("Text", self.text)
        f.addRow("Sensors (classic layout,\nfirst = big gauge)", self.metrics)
        f.addRow("Colours", crow)
        f.addRow("Brightness", bw)
        f.addRow("Rotation", self.rotation)
        f.addRow("Video FPS", self.fps)
        card.body.addLayout(f)
        card.setSizePolicy(QSizePolicy.Policy.Preferred, QSizePolicy.Policy.Maximum)
        right.addWidget(card)
        self.prev_card = prev = Card("Preview")
        self.preview = QLabel()
        self.preview.setAlignment(Qt.AlignCenter)
        self.preview.setMinimumHeight(220)
        self.layout_editor = LayoutEditor(self.spec)
        self.prev_stack = QStackedWidget()
        self.prev_stack.addWidget(self.preview)
        self.prev_stack.addWidget(self.layout_editor)
        prev.body.addWidget(self.prev_stack)
        right.addWidget(prev, 1)
        btns = QHBoxLayout()
        btns.addStretch()
        apply = QPushButton("Apply")
        apply.setObjectName("primary")
        apply.clicked.connect(self._apply)
        btns.addWidget(apply)
        right.addLayout(btns)
        row.addLayout(right, 1)
        self.body.addLayout(row, 1)
        self._targets: list[dict] = []
        self._values: dict = {}
        self.mode.currentIndexChanged.connect(self._mode_changed)
        self.layout_editor.changed.connect(self._mode_changed)
        for sig in (self.mode.currentIndexChanged, self.rotation.currentIndexChanged, self.path.editingFinished,
                    self.text.editingFinished, self.accent.changed, self.background.changed, self.metrics.itemChanged):
            sig.connect(self._render_preview)

    def on_status(self, st: dict) -> None:
        self._values = st.get("values", {})
        targets = [d for d in st.get("devices", []) if d["type"] == "lcd"]
        if [d["id"] for d in targets] != [d["id"] for d in self._targets]:
            self._targets = targets
            self.targets.blockSignals(True)
            self.targets.clear()
            self.targets.addItems([d["display"] for d in targets])
            self.targets.blockSignals(False)
            if targets:
                self.targets.setCurrentRow(0)
                self._load(0)
        if self.mode.currentData() == "sensors":
            self.layout_editor.set_values(self._values)
        elif self.mode.currentData() == "clock":
            self._render_preview()

    def _current(self) -> dict | None:
        row = self.targets.currentRow()
        return self._targets[row] if 0 <= row < len(self._targets) else None

    def _load(self, row: int) -> None:
        d = self._current()
        if not d:
            return
        s = cfgmod.screen_for(self.app.cfg, d["id"])
        self.mode.setCurrentIndex(max(0, self.mode.findData(s["mode"])))
        self.path.setText(s.get("path") or "")
        self.text.setText(s.get("text") or "")
        chosen = s.get("metrics") or []
        self.metrics.blockSignals(True)
        for i in range(self.metrics.count()):
            it = self.metrics.item(i)
            it.setCheckState(Qt.Checked if it.data(Qt.UserRole) in chosen else Qt.Unchecked)
        self.metrics.blockSignals(False)
        self.accent.set_color(s.get("accent") or "#00d1ff")
        self.background.set_color(s.get("background") or "#05070c")
        self.bright.setValue(int(s.get("brightness", 80)))
        rot = s.get("rotation")
        self.rotation.setCurrentIndex(self.rotation.findData(d.get("rotation", 0) if rot is None else rot))
        self.fps.setValue(int(s.get("fps", 24)))
        rot = self.rotation.currentData()
        self.layout_editor.values = self._values
        self.layout_editor.load(s, render.logical_size((d["width"], d["height"]), rot))
        self._mode_changed()

    def _mode_changed(self, *_):
        m = self.mode.currentData()
        self.path.setEnabled(m in ("image", "gif", "video"))
        self.text.setEnabled(m == "text")
        bg_video = layout.background_kind(self.layout_editor.background()[0]) == "video"
        self.metrics.setEnabled(m == "sensors" and self.layout_editor.mods is None)
        self.fps.setEnabled(m == "video" or (m == "sensors" and bg_video))
        self.prev_stack.setCurrentIndex(1 if m == "sensors" else 0)
        form = self.content_form
        form.setRowVisible(self.path_row, m in ("image", "gif", "video"))
        form.setRowVisible(self.text_row, m == "text")
        form.setRowVisible(self.metrics, m == "sensors" and self.layout_editor.mods is None)
        form.setRowVisible(self.fps, m == "video" or (m == "sensors" and bg_video))
        self.prev_card.title.setText("Layout" if m == "sensors" else "Preview")

    def _browse(self) -> None:
        filters = {"image": "Images (*.png *.jpg *.jpeg *.webp *.bmp)", "gif": "GIF (*.gif)", "video": "Video (*.mp4 *.mkv *.webm *.mov *.avi)"}
        path, _ = QFileDialog.getOpenFileName(self, "Choose file", os.path.expanduser("~"), filters.get(self.mode.currentData(), "All files (*)"))
        if path:
            self.path.setText(path)
            self._render_preview()

    def spec(self) -> dict:
        metrics = []
        for i in range(self.metrics.count()):
            it = self.metrics.item(i)
            if it.checkState() == Qt.Checked:
                metrics.append(it.data(Qt.UserRole))
        return {
            "mode": self.mode.currentData(),
            "path": self.path.text(),
            "text": self.text.text(),
            "metrics": metrics or ["cpu_temp"],
            "accent": self.accent.color,
            "background": self.background.color,
            "brightness": self.bright.value(),
            "rotation": self.rotation.currentData(),
            "fps": self.fps.value(),
            **self._layout_fields(),
        }

    def _layout_fields(self) -> dict:
        ed = getattr(self, "layout_editor", None)
        if ed is None:  # still being built
            return {"modules": None, "bg_path": "", "bg_dim": 0, "font": ""}
        path, dim = ed.background()
        return {"modules": ed.modules(), "bg_path": path, "bg_dim": dim, "font": ed.font_family()}

    def _render_preview(self, *_):
        d = self._current()
        if not d:
            self.preview.setText("No LCD connected")
            return
        spec = self.spec()
        size = render.logical_size((d["width"], d["height"]), spec["rotation"])
        if spec["mode"] == "sensors":
            self.layout_editor.set_lcd(size)
            self.layout_editor.refresh()
            self._mode_changed()
            return
        try:
            if spec["mode"] == "video":
                self.preview.setText("Video plays on the device")
                return
            img, _ = render.make_source(spec, size).next(self._values)
        except Exception as exc:  # noqa: BLE001 - show any render error inline
            self.preview.setText(f"Cannot render: {exc}")
            return
        pix = QPixmap.fromImage(ImageQt(img.convert("RGBA")))
        self.preview.setPixmap(pix.scaled(QSize(max(100, self.preview.width() - 20), 260), Qt.KeepAspectRatio, Qt.SmoothTransformation))

    def _apply(self) -> None:
        d = self._current()
        if d:
            self.app.cfg.setdefault("screens", {})[d["id"]] = self.spec()
            self.app.push_config()


# ---------------------------------------------------------------------------
class MemoryCoolerPage(Page):
    """Thermalright MC-3 Digital: TRCC's colour modes and display selection."""

    title = "RAM cooler"

    def __init__(self, app) -> None:
        super().__init__(app)
        row = QHBoxLayout()
        self.targets = QListWidget()
        self.targets.setFixedWidth(280)
        self.targets.currentRowChanged.connect(self._load)
        row.addWidget(self.targets)
        right = QVBoxLayout()

        self.preview = Mc3Preview()
        right.addWidget(self.preview)
        self.readings = QLabel()
        self.readings.setObjectName("muted")
        self.readings.setWordWrap(True)
        right.addWidget(self.readings)

        card = Card("Color setting")
        f = QFormLayout()
        self.mode = QComboBox()
        for key, label in tr.MODES.items():
            self.mode.addItem(label, key)
        self.color = ColorButton("#ffffff")
        swatches = QHBoxLayout()
        swatches.addWidget(self.color)
        for c in tr.PRESET_COLORS:
            b = SwatchButton(c)
            b.clicked.connect(lambda _=False, c=c: self._pick(c))
            swatches.addWidget(b)
        swatches.addStretch()
        bw, self.brightness = labeled_slider(0, 100, 100)
        f.addRow("Mode", self.mode)
        f.addRow("Colour", swatches)
        f.addRow("Brightness", bw)
        self.mode_hint = QLabel()
        self.mode_hint.setObjectName("muted")
        self.mode_hint.setWordWrap(True)
        f.addRow("", self.mode_hint)
        card.body.addLayout(f)
        right.addWidget(card)

        card = Card("Display selection")
        f = QFormLayout()
        self.display = QComboBox()
        self.display.addItem("Temp (°C/°F)", "temp")
        self.display.addItem("Speed (MT/s)", "speed")
        self.display.addItem("Used (GB)", "used")
        circ = QHBoxLayout()
        self.circulate = QCheckBox("Circulate every")
        self.interval = QSpinBox()
        self.interval.setRange(1, 60)
        self.interval.setSuffix(" s")
        circ.addWidget(self.circulate)
        circ.addWidget(self.interval)
        circ.addStretch()
        self.unit = QComboBox()
        self.unit.addItem("°C", "C")
        self.unit.addItem("°F", "F")
        f.addRow("Show", self.display)
        f.addRow("", circ)
        f.addRow("Temperature unit", self.unit)
        card.body.addLayout(f)
        right.addWidget(card)

        btns = QHBoxLayout()
        btns.addStretch()
        self.apply_all = QPushButton("Apply to all")
        self.apply_all.clicked.connect(lambda: self._apply(everything=True))
        apply = QPushButton("Apply")
        apply.setObjectName("primary")
        apply.clicked.connect(lambda: self._apply(everything=False))
        btns.addWidget(self.apply_all)
        btns.addWidget(apply)
        right.addLayout(btns)
        right.addStretch()
        row.addLayout(right, 1)
        self.body.addLayout(row, 1)

        for w in (self.mode, self.display, self.unit):
            w.currentIndexChanged.connect(self._update_preview)
        self.circulate.toggled.connect(self._update_preview)
        self.interval.valueChanged.connect(self._update_preview)
        self.brightness.valueChanged.connect(self._update_preview)
        self.color.changed.connect(self._update_preview)
        self._targets: list[str] = []
        self._values: dict = {}

    def on_status(self, st: dict) -> None:
        self._values = st.get("values", {})
        coolers = [d for d in st.get("devices", []) if d["type"] == "thermalright"]
        targets = [d["id"] for d in coolers] or ["*"]
        labels = [f"{d['display']}" for d in coolers] or ["No Thermalright device found (settings apply when one appears)"]
        if targets != self._targets:
            cur = max(0, self.targets.currentRow())
            self._targets = targets
            self.targets.blockSignals(True)
            self.targets.clear()
            self.targets.addItems(labels)
            self.targets.blockSignals(False)
            self.targets.setCurrentRow(min(cur, len(targets) - 1))
            self._load(self.targets.currentRow())
        v = self._values

        def fmt(k, f, unit):
            return "--" if v.get(k) is None else f.format(v[k]) + unit

        self.readings.setText(
            f"Memory: {fmt('mem_temp', '{:.0f}', ' °C')} · {fmt('mem_speed', '{:.0f}', ' MT/s')} · "
            f"{fmt('mem_used_gb', '{:.1f}', ' GB used')} · load {fmt('ram_used', '{:.0f}', '%')}"
            + ("" if v.get("mem_temp") is not None else "<br>No memory temperature sensor found (spd5118 / jc42).")
        )
        self.readings.setTextFormat(Qt.RichText)
        self._update_preview()

    def on_config(self) -> None:
        self._load(self.targets.currentRow())

    def _pick(self, c: str) -> None:
        self.color.set_color(c)
        if self.mode.currentData() in ("sync", "off", "color_cycle", "rainbow", "temperature", "load"):
            self.mode.setCurrentIndex(self.mode.findData("static"))
        self._update_preview()

    def _load(self, row: int) -> None:
        if row < 0 or row >= len(self._targets):
            return
        spec = tr.spec_for(self.app.cfg, self._targets[row])
        for w in (self.mode, self.display, self.unit, self.circulate, self.interval, self.brightness):
            w.blockSignals(True)
        self.mode.setCurrentIndex(max(0, self.mode.findData(spec.get("mode"))))
        self.color.set_color(spec.get("color", "#ffffff"))
        self.brightness.setValue(int(spec.get("brightness", 100)))
        self.display.setCurrentIndex(max(0, self.display.findData(spec.get("display"))))
        self.circulate.setChecked(bool(spec.get("circulate")))
        self.interval.setValue(int(spec.get("interval") or 2))
        self.unit.setCurrentIndex(max(0, self.unit.findData(spec.get("unit", "C"))))
        for w in (self.mode, self.display, self.unit, self.circulate, self.interval, self.brightness):
            w.blockSignals(False)
        self._update_preview()

    def spec(self) -> dict:
        return {
            "mode": self.mode.currentData(),
            "color": self.color.color,
            "brightness": self.brightness.value(),
            "display": self.display.currentData(),
            "circulate": self.circulate.isChecked(),
            "interval": self.interval.value(),
            "unit": self.unit.currentData(),
        }

    def _update_preview(self, *_):
        mode = self.mode.currentData()
        hints = {
            "sync": "Uses the effect from the Lighting page, so the RAM cooler matches your fans.",
            "temperature": "Colour by memory temperature: below 30 cyan, 50 green, 70 yellow, 90 orange, above red.",
            "load": "Colour by memory use (%): below 30 cyan, 50 green, 70 yellow, 90 orange, above red.",
        }
        self.mode_hint.setText(hints.get(mode, ""))
        self.mode_hint.setVisible(mode in hints)
        self.interval.setEnabled(self.circulate.isChecked())
        self.display.setEnabled(not self.circulate.isChecked())
        row = self.targets.currentRow()
        dev = self._targets[row] if 0 <= row < len(self._targets) else "*"
        light = self.app.cfg.get("lighting", {})
        self.preview.set(self.spec(), self._values, light.get(dev) or light.get("*"))

    def _apply(self, everything: bool) -> None:
        section = self.app.cfg.setdefault("thermalright", {})
        row = self.targets.currentRow()
        dev = self._targets[row] if 0 <= row < len(self._targets) else "*"
        spec = self.spec()
        if everything or dev == "*":
            section.clear()
            section["*"] = spec
        else:
            section[dev] = {**section.get(dev, {}), **spec}
        self.app.push_config()


# ---------------------------------------------------------------------------
class SettingsPage(Page):
    title = "Settings"

    def __init__(self, app) -> None:
        super().__init__(app)
        o = Card("OpenRGB (non Lian Li devices)")
        f = QFormLayout()
        self.orgb_enabled = QCheckBox("Control devices through the OpenRGB SDK server")
        self.orgb_follow = QCheckBox("OpenRGB devices follow the global effect")
        self.orgb_host = QLineEdit()
        self.orgb_port = QSpinBox()
        self.orgb_port.setRange(1, 65535)
        f.addRow(self.orgb_enabled)
        f.addRow(self.orgb_follow)
        f.addRow("Host", self.orgb_host)
        f.addRow("Port", self.orgb_port)
        self.orgb_devices = QListWidget()
        self.orgb_devices.setMinimumHeight(140)
        self._orgb_seen: list[tuple[str, str, bool]] = []
        self._orgb_rules: list[str] = []
        f.addRow("Devices LConnect controls", self.orgb_devices)
        note = QLabel("Only ticked devices are touched; everything else stays under OpenRGB's own control. "
                      "Start OpenRGB with its SDK server (openrgb --server, or services.hardware.openrgb on NixOS). "
                      "Lian Li hardware LConnect drives itself is never controlled through OpenRGB.")
        note.setWordWrap(True)
        note.setObjectName("muted")
        f.addRow(note)
        o.body.addLayout(f)
        self.body.addWidget(o)

        s = Card("Temperature sources")
        sf = QFormLayout()
        self.cpu_src = QComboBox()
        self.gpu_src = QComboBox()
        sf.addRow("CPU temperature", self.cpu_src)
        sf.addRow("GPU temperature", self.gpu_src)
        s.body.addLayout(sf)
        self.body.addWidget(s)

        a = Card("Appearance")
        af = QFormLayout()
        self.theme_combo = QComboBox()
        for key in theme.CHOICES:
            self.theme_combo.addItem(theme.LABELS[key], key)
        self.theme_note = QLabel("")
        self.theme_note.setObjectName("muted")
        self.theme_note.setWordWrap(True)
        af.addRow("Theme", self.theme_combo)
        af.addRow(self.theme_note)
        a.body.addLayout(af)
        self.body.addWidget(a)
        mgr = theme.manager()
        if mgr:
            self.theme_combo.setCurrentIndex(max(0, self.theme_combo.findData(mgr.choice)))
            self.theme_combo.currentIndexChanged.connect(lambda _i: mgr.set_choice(self.theme_combo.currentData()))
            mgr.changed.connect(lambda _name: self._theme_note())
            self._theme_note()
        else:
            a.hide()

        d = Card("Service")
        dl = QHBoxLayout()
        self.svc_label = QLabel("")
        self.svc_label.setObjectName("muted")
        start = QPushButton("Start daemon")
        start.clicked.connect(self.app.start_daemon)
        enable = QPushButton("Start at login")
        enable.clicked.connect(lambda: self._systemctl("enable", "--now", "lconnect.service"))
        dl.addWidget(self.svc_label, 1)
        dl.addWidget(start)
        dl.addWidget(enable)
        d.body.addLayout(dl)
        self.body.addWidget(d)

        save = QPushButton("Save settings")
        save.setObjectName("primary")
        save.clicked.connect(self._save)
        self.body.addWidget(save, alignment=Qt.AlignRight)
        self.body.addStretch()
        about = QLabel(f"LConnect {__version__} · config {cfgmod.config_path()}")
        about.setObjectName("muted")
        self.body.addWidget(about)

    def on_config(self) -> None:
        o = self.app.cfg.get("openrgb", {})
        self.orgb_enabled.setChecked(o.get("enabled", True))
        self.orgb_follow.setChecked(o.get("follow_global", True))
        self.orgb_host.setText(o.get("host", "127.0.0.1"))
        self.orgb_port.setValue(int(o.get("port", 6742)))
        sources = self.app.sensor_sources or ["auto"]
        for combo, key in ((self.cpu_src, "cpu_temp"), (self.gpu_src, "gpu_temp")):
            combo.clear()
            combo.addItems(sources)
            combo.setCurrentText(self.app.cfg.get("sensors", {}).get(key, "auto"))

    def on_status(self, st: dict) -> None:
        self.svc_label.setText(f"Daemon connected via {self.app.client.path}")
        seen = [(d["id"], d["display"], bool(d.get("owned_by_lconnect")))
                for d in st.get("devices", []) if d["type"] == "openrgb"]
        rules = [s for s in (st.get("openrgb", {}).get("selectors") or []) if s.lower().startswith("type:")]
        self._orgb_rules = rules
        if seen == self._orgb_seen:
            return
        self._orgb_seen = seen
        checked = {d["id"] for d in st.get("devices", []) if d["type"] == "openrgb" and d.get("controlled")}
        by_id = {d["id"]: d for d in st.get("devices", []) if d["type"] == "openrgb"}
        self.orgb_devices.clear()
        for dev_id, display, owned in seen:
            dev = by_id[dev_id]
            kind = dev.get("type_name", "")
            item = QListWidgetItem(f"{display}  ·  {kind}" if kind else display)
            item.setData(Qt.UserRole, dev_id)
            rule = next((r for r in rules if selector_matches(r, dev)), None)
            if owned:
                item.setFlags(item.flags() & ~Qt.ItemIsEnabled)
                item.setToolTip("LConnect drives this device directly, not through OpenRGB")
                item.setCheckState(Qt.Unchecked)
            elif rule:
                item.setFlags((item.flags() | Qt.ItemIsUserCheckable) & ~Qt.ItemIsEnabled)
                item.setToolTip(f"Selected by the rule {rule!r} in the config")
                item.setCheckState(Qt.Checked)
            else:
                item.setFlags(item.flags() | Qt.ItemIsUserCheckable)
                item.setCheckState(Qt.Checked if dev_id in checked else Qt.Unchecked)
            self.orgb_devices.addItem(item)

    def _save(self) -> None:
        old = self.app.cfg.get("openrgb", {})
        devices = old.get("devices")
        if self._orgb_seen:  # only rewrite the list once we have seen OpenRGB's devices
            rules = list(self._orgb_rules)  # keep "type:" rules from the config or NixOS
            ticked = []
            for i in range(self.orgb_devices.count()):
                item = self.orgb_devices.item(i)
                if item.flags() & Qt.ItemIsEnabled and item.checkState() == Qt.Checked:
                    ticked.append(item.data(Qt.UserRole))
            devices = rules + ticked
        self.app.cfg["openrgb"] = {
            "enabled": self.orgb_enabled.isChecked(),
            "follow_global": self.orgb_follow.isChecked(),
            "host": self.orgb_host.text() or "127.0.0.1",
            "port": self.orgb_port.value(),
            "devices": devices,
        }
        self.app.cfg["sensors"] = {"cpu_temp": self.cpu_src.currentText(), "gpu_temp": self.gpu_src.currentText()}
        self.app.push_config()

    def _theme_note(self) -> None:
        mgr = theme.manager()
        name = theme.LABELS[mgr.name]
        if theme.env_overrides():
            text = f"Showing {name.lower()}, set by LCONNECT_THEME for this run."
            self.theme_combo.setEnabled(False)
        elif mgr.choice == "system":
            sys_scheme = theme.system_scheme()
            text = (f"Your desktop prefers {sys_scheme}, so LConnect is {name.lower()}." if sys_scheme
                    else "Your desktop doesn't say whether it prefers light or dark, so LConnect stays dark.")
        else:
            text = "Saved for this computer. The change applies straight away."
        self.theme_note.setText(text)

    def _systemctl(self, *args) -> None:
        r = subprocess.run(["systemctl", "--user", *args], capture_output=True, text=True)
        QMessageBox.information(self, "systemd", (r.stdout + r.stderr).strip() or "Done")


# ---------------------------------------------------------------------------
class MainWindow(QMainWindow):
    def __init__(self) -> None:
        super().__init__()
        self.setWindowTitle("LConnect")
        self.resize(1180, 820)
        self.client = IpcClient(timeout=5)
        self.cfg: dict = copy.deepcopy(cfgmod.DEFAULT_CONFIG)
        self.sensor_sources: list[str] = ["auto"]
        self.connected = False

        root = QWidget()
        lay = QHBoxLayout(root)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(0)
        self.nav = QListWidget()
        self.nav.setObjectName("nav")
        self.nav.setFixedWidth(190)
        self.stack = QStackedWidget()
        self.pages = [OverviewPage(self), CoolingPage(self), LightingPage(self), ScreensPage(self),
                      MemoryCoolerPage(self), SettingsPage(self)]
        for p in self.pages:
            self.nav.addItem(p.title)
            scroll = QScrollArea()
            scroll.setWidgetResizable(True)
            scroll.setFrameShape(QScrollArea.NoFrame)
            scroll.setWidget(p)
            self.stack.addWidget(scroll)
        self.nav.currentRowChanged.connect(self.stack.setCurrentIndex)
        self.nav.setCurrentRow(0)
        right = QVBoxLayout()
        right.setContentsMargins(0, 0, 0, 0)
        self.banner = QLabel()
        self.banner.setObjectName("banner")
        self.banner.setWordWrap(True)
        self.banner.hide()
        self.banner_btn = QPushButton("Start daemon")
        self.banner_btn.clicked.connect(self.start_daemon)
        self.banner_btn.hide()
        brow = QHBoxLayout()
        brow.setContentsMargins(20, 12, 20, 0)
        brow.addWidget(self.banner, 1)
        brow.addWidget(self.banner_btn)
        right.addLayout(brow)
        right.addWidget(self.stack, 1)
        lay.addWidget(self.nav)
        lay.addLayout(right, 1)
        self.setCentralWidget(root)

        self.timer = QTimer(self)
        self.timer.timeout.connect(self.refresh)
        self.timer.start(1500)
        QTimer.singleShot(0, self.refresh)
        self._tray()

    def changeEvent(self, ev) -> None:
        # Pick up a desktop light/dark switch the platform didn't announce.
        if ev.type() == QEvent.ActivationChange and self.isActiveWindow() and theme.manager():
            theme.manager().refresh_soon()
        super().changeEvent(ev)

    def _tray(self) -> None:
        if not QSystemTrayIcon.isSystemTrayAvailable():
            return
        self.tray = QSystemTrayIcon(self.windowIcon(), self)
        menu = QMenu()
        show = QAction("Show", self)
        show.triggered.connect(self.showNormal)
        quit_ = QAction("Quit", self)
        quit_.triggered.connect(QApplication.quit)
        menu.addAction(show)
        menu.addAction(quit_)
        self.tray.setContextMenu(menu)
        self.tray.setToolTip("LConnect")
        self.tray.show()

    def show_error(self, msg: str | None, can_start: bool = False) -> None:
        self.banner.setVisible(bool(msg))
        self.banner_btn.setVisible(bool(msg) and can_start)
        if msg:
            self.banner.setText(msg)

    def refresh(self) -> None:
        try:
            if not self.connected:
                self.cfg = self.client.call("get_config")["config"]
                self.sensor_sources = self.client.call("sensors").get("sources", ["auto"])
                self.connected = True
                for p in self.pages:
                    p.on_config()
            st = self.client.call("status")
            self.show_error(None)
        except DaemonNotRunning:
            self.connected = False
            self.show_error("The LConnect daemon is not running, so devices can't be controlled. "
                            "Start it here or with: systemctl --user start lconnect", can_start=True)
            return
        except Exception as exc:  # noqa: BLE001
            self.connected = False
            self.show_error(f"Daemon error: {exc}")
            return
        for p in self.pages:
            p.on_status(st)

    def push_config(self) -> None:
        try:
            self.client.call("set_config", config=self.cfg)
            self.cfg = self.client.call("get_config")["config"]
            self.statusBar().showMessage("Applied", 2500)
        except Exception as exc:  # noqa: BLE001
            QMessageBox.warning(self, "LConnect", f"Could not apply settings: {exc}")

    def start_daemon(self) -> None:
        if shutil.which("systemctl"):
            r = subprocess.run(["systemctl", "--user", "start", "lconnect.service"], capture_output=True)
            if r.returncode == 0:
                QTimer.singleShot(1500, self.refresh)
                return
        subprocess.Popen([sys.executable, "-m", "lconnect", "daemon"], start_new_session=True,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        QTimer.singleShot(2000, self.refresh)


def create_app(argv: list[str]) -> QApplication:
    app = QApplication(argv)
    app.setApplicationName("LConnect")
    app.setDesktopFileName("lconnect")
    app.theme = theme.ThemeManager(app)
    return app


def main() -> None:
    app = create_app(sys.argv)
    icon = QIcon.fromTheme("lconnect", QIcon(os.path.join(os.path.dirname(__file__), "icon.svg")))
    app.setWindowIcon(icon)
    w = MainWindow()
    w.show()
    sys.exit(app.exec())


if __name__ == "__main__":
    main()
