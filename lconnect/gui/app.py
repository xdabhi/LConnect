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
    QCheckBox,
    QComboBox,
    QFileDialog,
    QFormLayout,
    QGridLayout,
    QHBoxLayout,
    QInputDialog,
    QLabel,
    QLineEdit,
    QListWidget,
    QListWidgetItem,
    QMainWindow,
    QMessageBox,
    QPushButton,
    QScrollArea,
    QSizePolicy,
    QSlider,
    QSpinBox,
    QStackedWidget,
    QSystemTrayIcon,
    QMenu,
    QVBoxLayout,
    QWidget,
)

from .. import __version__, effects, layout, render
from .. import config as cfgmod
from ..ipc import DaemonNotRunning, IpcClient
from ..openrgb_bridge import selector_matches
from ..sensors import METRICS
from . import theme
from .layout_editor import LayoutEditor
from ..devices import thermalright as tr
from .widgets import Card, ColorButton, CurveEditor, LedPreview, Mc3Preview, StatTile, SwatchButton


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
            if d.get("fan_rpm"):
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
    title = "Cooling"

    def __init__(self, app) -> None:
        super().__init__(app)
        row = QHBoxLayout()
        self.targets = QListWidget()
        self.targets.setFixedWidth(260)
        self.targets.currentRowChanged.connect(self._load_target)
        row.addWidget(self.targets)

        right = QVBoxLayout()
        self.fan_card = Card("Fans")
        f = QFormLayout()
        self.fan_mode = QComboBox()
        self.fan_mode.addItems(["Curve", "Fixed speed", "Hardware default"])
        self.fan_curve = QComboBox()
        self.fan_sensor = QComboBox()
        w, self.fan_fixed = labeled_slider(0, 100, 50)
        f.addRow("Mode", self.fan_mode)
        f.addRow("Curve", self.fan_curve)
        f.addRow("Temperature", self.fan_sensor)
        f.addRow("Fixed speed", w)
        self.fan_card.body.addLayout(f)
        right.addWidget(self.fan_card)

        self.pump_card = Card("Pump")
        p = QFormLayout()
        self.pump_mode = QComboBox()
        self.pump_mode.addItems(["Curve", "Fixed speed", "Hardware default"])
        self.pump_curve = QComboBox()
        self.pump_sensor = QComboBox()
        w2, self.pump_fixed = labeled_slider(0, 100, 80)
        p.addRow("Mode", self.pump_mode)
        p.addRow("Curve", self.pump_curve)
        p.addRow("Temperature", self.pump_sensor)
        p.addRow("Fixed speed", w2)
        self.pump_card.body.addLayout(p)
        right.addWidget(self.pump_card)

        apply = QPushButton("Apply")
        apply.setObjectName("primary")
        apply.clicked.connect(self._apply_target)
        right.addWidget(apply, alignment=Qt.AlignRight)
        right.addStretch()
        row.addLayout(right, 1)
        self.body.addLayout(row)

        cc = Card("Fan curves")
        top = QHBoxLayout()
        self.curve_pick = QComboBox()
        self.curve_pick.currentTextChanged.connect(self._load_curve)
        self.curve_sensor = QComboBox()
        new = QPushButton("New")
        new.clicked.connect(self._new_curve)
        delete = QPushButton("Delete")
        delete.clicked.connect(self._delete_curve)
        save = QPushButton("Save curve")
        save.setObjectName("primary")
        save.clicked.connect(self._save_curve)
        top.addWidget(QLabel("Curve"))
        top.addWidget(self.curve_pick, 1)
        top.addWidget(QLabel("Default sensor"))
        top.addWidget(self.curve_sensor, 1)
        top.addWidget(new)
        top.addWidget(delete)
        top.addWidget(save)
        cc.body.addLayout(top)
        self.editor = CurveEditor()
        cc.body.addWidget(self.editor)
        hint = QLabel("Drag points · double-click to add · right-click to remove")
        hint.setObjectName("muted")
        cc.body.addWidget(hint)
        self.body.addWidget(cc, 1)
        self._ids: list[tuple[str, str]] = []
        self._values: dict = {}

    def _sensor_choices(self) -> list[str]:
        return ["cpu_temp", "gpu_temp", "coolant_temp"] + [s for s in self.app.sensor_sources if s.startswith("hwmon:")]

    def on_config(self) -> None:
        cfg = self.app.cfg
        names = sorted(cfg.get("curves", {}))
        for combo in (self.fan_curve, self.pump_curve):
            cur = combo.currentText()
            combo.blockSignals(True)
            combo.clear()
            combo.addItems(names)
            if cur in names:
                combo.setCurrentText(cur)
            combo.blockSignals(False)
        cur = self.curve_pick.currentText()
        self.curve_pick.blockSignals(True)
        self.curve_pick.clear()
        self.curve_pick.addItems(names)
        self.curve_pick.setCurrentText(cur if cur in names else (names[0] if names else ""))
        self.curve_pick.blockSignals(False)
        self.curve_sensor.clear()
        self.curve_sensor.addItems(self._sensor_choices())
        for combo in (self.fan_sensor, self.pump_sensor):
            cur = combo.currentData()
            combo.blockSignals(True)
            combo.clear()
            combo.addItem("Same as the curve", "")
            for key in self._sensor_choices():
                combo.addItem(self.SENSOR_LABELS.get(key, key), key)
            self._set_sensor(combo, cur or "")
            combo.blockSignals(False)
        self._load_curve(self.curve_pick.currentText())

    def on_status(self, st: dict) -> None:
        self._values = st.get("values", {})
        # An AIO gets two entries, its fans and its pump, each with its own settings.
        ids: list[tuple[str, str]] = []
        labels: list[str] = []
        for d in st.get("devices", []):
            if not (d["type"] == "wireless" or (d["type"] == "lcd" and d.get("is_aio") and not d.get("wireless_mode"))):
                continue
            fans = d.get("fan_count", 0) if d["type"] == "wireless" else 3
            ids.append((d["id"], "fans"))
            labels.append(f"{d['display']}  ({fans} {'radiator fans' if d.get('is_aio') else 'fans'})")
            if d.get("is_aio"):
                ids.append((d["id"], "pump"))
                labels.append(f"{d['display']}  (pump)")
        if ids != self._ids:
            self._ids = ids
            cur = self.targets.currentRow()
            self.targets.blockSignals(True)
            self.targets.clear()
            for label in labels:
                self.targets.addItem(QListWidgetItem(label))
            self.targets.blockSignals(False)
            self.targets.setCurrentRow(max(0, min(cur, len(ids) - 1)) if ids else -1)
            self._load_target(self.targets.currentRow())
        curve = self.app.cfg.get("curves", {}).get(self.curve_pick.currentText(), {})
        self.editor.set_current(self._values.get(curve.get("sensor", "cpu_temp")))

    SENSOR_LABELS = {"cpu_temp": "CPU temperature", "gpu_temp": "GPU temperature", "coolant_temp": "Coolant temperature"}

    def _set_sensor(self, combo: QComboBox, key: str) -> None:
        i = combo.findData(key)
        if i < 0:
            combo.addItem(key, key)
            i = combo.count() - 1
        combo.setCurrentIndex(i)

    def _mode_index(self, mode: str) -> int:
        return {"curve": 0, "fixed": 1, "hardware": 2}.get(mode, 0)

    def _load_target(self, row: int) -> None:
        if row < 0 or row >= len(self._ids):
            self.fan_card.setEnabled(False)
            self.pump_card.setVisible(False)
            return
        dev_id, part = self._ids[row]
        self.fan_card.setEnabled(True)
        self.fan_card.setVisible(part == "fans")
        c = cfgmod.cooling_for(self.app.cfg, dev_id)
        self.fan_mode.setCurrentIndex(self._mode_index(c["mode"]))
        self.fan_curve.setCurrentText(c["curve"])
        self._set_sensor(self.fan_sensor, c.get("sensor") or "")
        self.fan_fixed.setValue(int(c["percent"]))
        self.pump_card.setVisible(part == "pump")
        if part == "pump":
            p = cfgmod.pump_for(self.app.cfg, dev_id)
            self.pump_mode.setCurrentIndex(self._mode_index(p["mode"]))
            self.pump_curve.setCurrentText(p["curve"])
            self._set_sensor(self.pump_sensor, p.get("sensor") or "")
            self.pump_fixed.setValue(int(p["percent"]))

    def _apply_target(self) -> None:
        row = self.targets.currentRow()
        if row < 0:
            return
        dev_id, part = self._ids[row]
        modes = ["curve", "fixed", "hardware"]
        entry = self.app.cfg.setdefault("cooling", {}).setdefault(dev_id, {})
        if part == "fans":
            entry.update(mode=modes[self.fan_mode.currentIndex()], curve=self.fan_curve.currentText(),
                         percent=self.fan_fixed.value(), sensor=self.fan_sensor.currentData() or "")
        else:
            entry["pump"] = {"mode": modes[self.pump_mode.currentIndex()], "curve": self.pump_curve.currentText(),
                             "percent": self.pump_fixed.value(), "sensor": self.pump_sensor.currentData() or ""}
        self.app.push_config()

    def _load_curve(self, name: str) -> None:
        curve = self.app.cfg.get("curves", {}).get(name)
        if not curve:
            return
        sensor = curve.get("sensor", "cpu_temp")
        if self.curve_sensor.findText(sensor) < 0:
            self.curve_sensor.addItem(sensor)
        self.curve_sensor.setCurrentText(sensor)
        self.editor.set_points(curve.get("points", []))

    def _save_curve(self) -> None:
        name = self.curve_pick.currentText()
        if not name:
            return
        self.app.cfg["curves"][name] = {"sensor": self.curve_sensor.currentText(), "points": self.editor.points}
        self.app.push_config()

    def _new_curve(self) -> None:
        name, ok = QInputDialog.getText(self, "New curve", "Name:")
        if ok and name:
            self.app.cfg["curves"][name] = {"sensor": "cpu_temp", "points": [[30, 30], [60, 60], [80, 100]]}
            self.app.push_config()
            self.on_config()
            self.curve_pick.setCurrentText(name)

    def _delete_curve(self) -> None:
        name = self.curve_pick.currentText()
        if name and len(self.app.cfg["curves"]) > 1:
            del self.app.cfg["curves"][name]
            self.app.push_config()
            self.on_config()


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
