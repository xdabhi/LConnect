"""Screens page: drag-and-drop editor for the LCD's sensor dashboard layout."""

from __future__ import annotations

import copy
import os

from PIL import Image
from PIL.ImageQt import ImageQt
from PySide6.QtCore import QPointF, QRectF, Qt, Signal
from PySide6.QtGui import QImage, QPainter, QPen
from PySide6.QtWidgets import (
    QAbstractItemView,
    QCheckBox,
    QComboBox,
    QFileDialog,
    QFormLayout,
    QFrame,
    QGridLayout,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QListWidget,
    QMenu,
    QPushButton,
    QScrollArea,
    QSizePolicy,
    QSlider,
    QSpinBox,
    QVBoxLayout,
    QWidget,
)

from .. import layout, render
from ..effects import parse_color
from ..sensors import METRICS
from . import theme
from .widgets import ColorButton

CLOCK_FORMATS = ["%H:%M", "%H:%M:%S", "%I:%M %p", "%a %d %b", "%A", "%d/%m/%Y", "%B %d"]
SNAP_PX = 6  # LCD pixels


class LayoutCanvas(QWidget):
    """Shows the rendered LCD frame; click a module to select it, drag to move,
    scroll to resize, arrow keys to nudge (Shift: 10 px), Delete to remove."""

    selected = Signal(int)
    moved = Signal(int, float, float)  # module index, new x, new y (fractions)
    resized = Signal(int, float)  # module index, scale factor
    delete_requested = Signal(int)
    drag_finished = Signal()

    def __init__(self, parent=None) -> None:
        super().__init__(parent)
        self.image: QImage | None = None
        self.lcd = (480, 480)
        self.boxes: list[tuple[int, int, int, int]] = []
        self.mods: list[dict] = []
        self.current = -1
        self.interactive = True
        self.guides: list[tuple[str, float]] = []
        self._drag = None
        self.setMinimumSize(280, 280)
        self.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)
        self.setFocusPolicy(Qt.StrongFocus)
        self.setMouseTracking(True)

    def set_frame(self, img: Image.Image, boxes, mods, lcd) -> None:
        self._pil = img.convert("RGBA")
        self.image = ImageQt(self._pil)
        self.boxes, self.mods, self.lcd = list(boxes), list(mods), lcd
        self.update()

    # geometry ------------------------------------------------------------
    def _scale(self) -> tuple[float, float, float]:
        lw, lh = self.lcd
        s = min((self.width() - 16) / lw, (self.height() - 16) / lh)
        return s, (self.width() - lw * s) / 2, (self.height() - lh * s) / 2

    def _to_lcd(self, pos) -> tuple[float, float]:
        s, ox, oy = self._scale()
        return (pos.x() - ox) / s, (pos.y() - oy) / s

    def _hit(self, x: float, y: float) -> int:
        """The smallest module under the point (so readouts inside a big gauge stay reachable);
        on a tie the one drawn last, which is on top."""
        best, best_area = -1, None
        for i, (x0, y0, x1, y1) in enumerate(self.boxes):
            if x1 > x0 and x0 - 3 <= x <= x1 + 3 and y0 - 3 <= y <= y1 + 3:
                area = (x1 - x0) * (y1 - y0)
                if best_area is None or area <= best_area:
                    best, best_area = i, area
        return best

    # painting ------------------------------------------------------------
    def paintEvent(self, _ev) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.setRenderHint(QPainter.SmoothPixmapTransform)
        p.fillRect(self.rect(), theme.color("canvas"))
        if self.image is None:
            p.end()
            return
        s, ox, oy = self._scale()
        lw, lh = self.lcd
        target = QRectF(ox, oy, lw * s, lh * s)
        p.drawImage(target, self.image)
        p.setPen(QPen(theme.color("border_strong"), 1))
        p.drawRect(target)
        if self.interactive:
            for i, (x0, y0, x1, y1) in enumerate(self.boxes):
                if x1 <= x0:
                    continue
                r = QRectF(ox + x0 * s, oy + y0 * s, (x1 - x0) * s, (y1 - y0) * s)
                if i == self.current:
                    p.setPen(QPen(theme.color("accent"), 2))
                    p.drawRect(r)
                    m = self.mods[i]
                    ax, ay = ox + m["x"] * lw * s, oy + m["y"] * lh * s
                    p.setBrush(theme.color("accent"))
                    p.drawEllipse(QPointF(ax, ay), 4, 4)
                    p.setBrush(Qt.NoBrush)
                else:
                    p.setPen(QPen(theme.color("box"), 1, Qt.DashLine))
                    p.drawRect(r)
            p.setPen(QPen(theme.color("guide"), 1, Qt.DashLine))
            for axis, v in self.guides:
                if axis == "x":
                    p.drawLine(QPointF(ox + v * s, oy), QPointF(ox + v * s, oy + lh * s))
                else:
                    p.drawLine(QPointF(ox, oy + v * s), QPointF(ox + lw * s, oy + v * s))
        p.end()

    # interaction -----------------------------------------------------------
    def mousePressEvent(self, ev) -> None:
        if not self.interactive or ev.button() != Qt.LeftButton:
            return
        self.setFocus()
        x, y = self._to_lcd(ev.position())
        i = self._hit(x, y)
        self.current = i
        self.selected.emit(i)
        if i >= 0:
            m = self.mods[i]
            self._drag = (i, x, y, m["x"], m["y"], self.boxes[i])
        self.update()

    def mouseMoveEvent(self, ev) -> None:
        if self._drag is None:
            x, y = self._to_lcd(ev.position())
            self.setCursor(Qt.SizeAllCursor if self.interactive and self._hit(x, y) >= 0 else Qt.ArrowCursor)
            return
        i, sx, sy, mx, my, (x0, y0, x1, y1) = self._drag
        x, y = self._to_lcd(ev.position())
        dx, dy = x - sx, y - sy
        lw, lh = self.lcd
        self.guides = []
        if not ev.modifiers() & Qt.AltModifier:  # Alt: no snapping
            dx = self._snap("x", dx, (x0, (x0 + x1) / 2, x1), [0, lw / 2, lw], i, 0)
            dy = self._snap("y", dy, (y0, (y0 + y1) / 2, y1), [0, lh / 2, lh], i, 1)
        self.moved.emit(i, mx + dx / lw, my + dy / lh)

    def _snap(self, axis, d, edges, targets, i, k):
        """Snap a box edge or centre to the canvas edges/centre or another module's edges/centre."""
        cands = list(targets)
        for j, b in enumerate(self.boxes):
            if j != i and b[2] > b[0]:
                cands += [b[k], (b[k] + b[k + 2]) / 2, b[k + 2]]
        best = None
        for e in edges:
            for t in cands:
                off = t - (e + d)
                if abs(off) <= SNAP_PX and (best is None or abs(off) < abs(best[0])):
                    best = (off, t)
        if best:
            self.guides.append((axis, best[1]))
            return d + best[0]
        return d

    def mouseReleaseEvent(self, _ev) -> None:
        if self._drag is not None:
            self._drag = None
            self.guides = []
            self.drag_finished.emit()
            self.update()

    def wheelEvent(self, ev) -> None:
        if self.interactive and self.current >= 0:
            step = 1.04 if ev.angleDelta().y() > 0 else 1 / 1.04
            self.resized.emit(self.current, step)
            ev.accept()

    def keyPressEvent(self, ev) -> None:
        i = self.current
        if not self.interactive or i < 0 or i >= len(self.mods):
            return super().keyPressEvent(ev)
        step = 10 if ev.modifiers() & Qt.ShiftModifier else 1
        lw, lh = self.lcd
        m = self.mods[i]
        moves = {Qt.Key_Left: (-step, 0), Qt.Key_Right: (step, 0), Qt.Key_Up: (0, -step), Qt.Key_Down: (0, step)}
        if ev.key() in moves:
            dx, dy = moves[ev.key()]
            self.moved.emit(i, m["x"] + dx / lw, m["y"] + dy / lh)
            self.drag_finished.emit()
        elif ev.key() in (Qt.Key_Delete, Qt.Key_Backspace):
            self.delete_requested.emit(i)
        else:
            super().keyPressEvent(ev)


def _module_title(m: dict) -> str:
    kind = layout.MODULE_TYPES.get(m["type"], m["type"])
    if m["type"] in ("gauge", "value", "bar"):
        what = m["label"] or METRICS.get(m["metric"], (m["metric"],))[0]
    elif m["type"] == "clock":
        what = "analog" if m["style"] == "analog" else m["format"]
    elif m["type"] == "text":
        what = m["text"][:20]
    else:
        what = layout.STYLES["line"][m["style"]].lower()
    return f"{kind}: {what}"


class LayoutEditor(QWidget):
    """Edits the ``modules``, ``bg_path`` and ``bg_dim`` of a screen spec.

    ``spec_fn`` returns the page's whole current spec (accent, colours, metrics...).
    """

    changed = Signal()

    def __init__(self, spec_fn, parent=None) -> None:
        super().__init__(parent)
        self.spec_fn = spec_fn
        self.lcd = (480, 480)
        self.values: dict = {}
        self.mods: list[dict] | None = None  # None = classic layout from the metrics list
        self._bg_cache: tuple | None = None
        self._loading = False

        outer = QHBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        left = QVBoxLayout()
        self.canvas = LayoutCanvas()
        left.addWidget(self.canvas, 1)
        hint = QLabel("Drag to move · scroll to resize · arrows nudge (Shift ×10) · Alt turns off snapping")
        hint.setObjectName("muted")
        hint.setWordWrap(True)
        left.addWidget(hint)
        outer.addLayout(left, 3)

        right = QVBoxLayout()
        # background
        bgrow = QHBoxLayout()
        self.bg_path = QLineEdit()
        self.bg_path.setPlaceholderText("Solid colour (no file)")
        b = QPushButton("Browse…")
        b.clicked.connect(self._browse_bg)
        c = QPushButton("Clear")
        c.clicked.connect(lambda: (self.bg_path.setText(""), self._bg_changed()))
        self.bg_path.editingFinished.connect(self._bg_changed)
        bgrow.addWidget(self.bg_path, 1)
        bgrow.addWidget(b)
        bgrow.addWidget(c)
        dimrow = QHBoxLayout()
        self.bg_dim = QSlider(Qt.Horizontal)
        self.bg_dim.setRange(0, 80)
        self.dim_label = QLabel("0%")
        self.dim_label.setMinimumWidth(40)
        self.bg_dim.valueChanged.connect(lambda v: (self.dim_label.setText(f"{v}%"), self._emit()))
        dimrow.addWidget(self.bg_dim, 1)
        dimrow.addWidget(self.dim_label)
        bgf = QFormLayout()
        bgf.addRow("Background", bgrow)
        bgf.addRow("Darken it", dimrow)
        self.font_combo = QComboBox()
        for key, name in render.FONT_FAMILIES.items():
            self.font_combo.addItem(name, key)
        self.font_combo.currentIndexChanged.connect(lambda: self._loading or self._emit())
        bgf.addRow("Font", self.font_combo)
        right.addLayout(bgf)

        # module list
        self.list = QListWidget()
        self.list.setMinimumHeight(110)
        self.list.setMaximumHeight(170)
        self.list.setSelectionMode(QAbstractItemView.SingleSelection)
        self.list.currentRowChanged.connect(self._select)
        right.addWidget(self.list)
        btns = QGridLayout()
        add = QPushButton("Add…")
        menu = QMenu(add)
        for t, name in layout.MODULE_TYPES.items():
            menu.addAction(name, lambda t=t: self._add(t))
        add.setMenu(menu)
        dup = QPushButton("Duplicate")
        dup.clicked.connect(self._duplicate)
        rem = QPushButton("Remove")
        rem.clicked.connect(lambda: self._remove(self.list.currentRow()))
        up = QPushButton("Bring forward")
        up.clicked.connect(lambda: self._reorder(1))
        down = QPushButton("Send back")
        down.clicked.connect(lambda: self._reorder(-1))
        preset = QPushButton("Start from…")
        pmenu = QMenu(preset)
        for key, (name, _) in layout.PRESETS.items():
            pmenu.addAction(name, lambda key=key: self._preset(key))
        preset.setMenu(pmenu)
        for i, w in enumerate((add, dup, rem, up, down, preset)):
            btns.addWidget(w, i // 3, i % 3)
        right.addLayout(btns)

        # properties
        f = QFormLayout()
        self.f = f
        self.w_type = QComboBox()
        for k, v in layout.MODULE_TYPES.items():
            self.w_type.addItem(v, k)
        self.w_style = QComboBox()
        self.w_metric = QComboBox()
        self.w_metric.setEditable(True)
        for k, (lab, unit) in METRICS.items():
            self.w_metric.addItem(f"{lab} ({unit})", k)
        pos = QHBoxLayout()
        self.w_x, self.w_y = QSpinBox(), QSpinBox()
        for s in (self.w_x, self.w_y):
            s.setRange(-480, 2400)
            s.setSuffix(" px")
        pos.addWidget(QLabel("X"))
        pos.addWidget(self.w_x)
        pos.addWidget(QLabel("Y"))
        pos.addWidget(self.w_y)
        self.w_anchor = QComboBox()
        names = {"l": "left", "m": "centre", "r": "right", "t": "top", "b": "bottom"}
        for a in layout.ANCHORS:
            v = "centre" if a == "mm" else f"{names[a[1]]} {names[a[0]]}".replace("centre ", "").replace(" centre", "")
            self.w_anchor.addItem(v, a)
        pos.addWidget(self.w_anchor)
        sz = QHBoxLayout()
        self.w_size, self.w_width = QSpinBox(), QSpinBox()
        self.w_size.setRange(3, 2000)
        self.w_width.setRange(5, 2000)
        for s in (self.w_size, self.w_width):
            s.setSuffix(" px")
        sz.addWidget(self.w_size)
        self.width_label = QLabel("Length")
        sz.addWidget(self.width_label)
        sz.addWidget(self.w_width)
        self.ring_label = QLabel("Ring")
        self.w_ring = QSpinBox()
        self.w_ring.setRange(0, 300)
        self.w_ring.setSuffix(" px")
        self.w_ring.setSpecialValueText("Auto")
        self.w_ring.setToolTip("Thickness of the gauge ring (Auto follows the style)")
        sz.addWidget(self.ring_label)
        sz.addWidget(self.w_ring)
        sz.addStretch()
        self.w_font = QComboBox()
        self.w_font.addItem("Same as the layout", "")
        for key, name in render.FONT_FAMILIES.items():
            self.w_font.addItem(name, key or "sans")
        self.w_label = QLineEdit()
        self.w_label.setPlaceholderText("Sensor's own name")
        self.w_text = QLineEdit()
        self.w_format = QComboBox()
        self.w_format.setEditable(True)
        self.w_format.addItems(CLOCK_FORMATS)
        checks = QHBoxLayout()
        self.w_show_label = QCheckBox("Label")
        self.w_show_unit = QCheckBox("Unit")
        self.w_upper = QCheckBox("Capitals")
        self.w_bold = QCheckBox("Bold")
        self.w_italic = QCheckBox("Italic")
        for w in (self.w_show_label, self.w_show_unit, self.w_upper, self.w_bold, self.w_italic):
            checks.addWidget(w)
        checks.addStretch()
        cols = QHBoxLayout()
        self.w_color = ColorButton("#ffffff")
        self.w_label_color = ColorButton("#aab4c3")
        self.w_accent = ColorButton("#00d1ff")
        self.w_accent_auto = QCheckBox("Use screen accent")
        for lab, w in (("Text", self.w_color), ("Label", self.w_label_color), ("Accent", self.w_accent)):
            cols.addWidget(QLabel(lab))
            cols.addWidget(w)
        cols.addStretch()
        trk = QHBoxLayout()
        self.w_track = ColorButton("#283038")
        self.w_track.setToolTip("Colour of the unfilled part of the ring or bar")
        self.w_track_auto = QCheckBox("Automatic (follows the background)")
        trk.addWidget(self.w_track)
        trk.addWidget(self.w_track_auto)
        trk.addStretch()
        self.w_track_row = trk
        outl = QHBoxLayout()
        self.w_shadow = QCheckBox("Dark outline for busy backgrounds")
        self.w_shadow_color = ColorButton("#000000")
        outl.addWidget(self.w_shadow)
        outl.addWidget(self.w_shadow_color)
        outl.addStretch()
        warn = QHBoxLayout()
        self.w_warn = QSpinBox()
        self.w_warn.setRange(-1, 10000)
        self.w_warn.setSpecialValueText("Off")
        self.w_warn_color = ColorButton("#ff5050")
        warn.addWidget(self.w_warn)
        warn.addWidget(self.w_warn_color)
        warn.addStretch()
        self.props_form = f
        f.addRow("Type", self.w_type)
        f.addRow("Style", self.w_style)
        f.addRow("Sensor", self.w_metric)
        f.addRow("Position", pos)
        f.addRow("Size", sz)
        f.addRow("Label", self.w_label)
        f.addRow("Font", self.w_font)
        f.addRow("Text", self.w_text)
        f.addRow("Format", self.w_format)
        f.addRow("Show", checks)
        f.addRow("Colours", cols)
        f.addRow("", self.w_accent_auto)
        f.addRow("Track", trk)
        f.addRow("Outline", outl)
        self.w_warn_row = warn
        f.addRow("Warn above", warn)
        right.addLayout(f)
        reset = QPushButton("Reset to classic layout")
        reset.clicked.connect(lambda: self._preset("classic"))
        right.addWidget(reset, alignment=Qt.AlignRight)
        right.addStretch()
        rw = QWidget()
        rw.setLayout(right)
        scroll = QScrollArea()
        scroll.setWidget(rw)
        scroll.setWidgetResizable(True)
        scroll.setFrameShape(QFrame.NoFrame)
        scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        scroll.setMinimumWidth(440)
        outer.addWidget(scroll, 2)

        # wiring
        self.canvas.selected.connect(self._canvas_select)
        self.canvas.moved.connect(self._canvas_move)
        self.canvas.resized.connect(self._canvas_resize)
        self.canvas.delete_requested.connect(self._remove)
        self.canvas.drag_finished.connect(self._sync_props)
        self.w_type.currentIndexChanged.connect(self._type_changed)
        self.w_style.currentIndexChanged.connect(lambda: self._set("style", self.w_style.currentData()))
        self.w_metric.currentIndexChanged.connect(self._metric_changed)
        self.w_metric.lineEdit().editingFinished.connect(self._metric_changed)
        self.w_x.valueChanged.connect(lambda v: self._set("x", v / self.lcd[0]))
        self.w_y.valueChanged.connect(lambda v: self._set("y", v / self.lcd[1]))
        self.w_anchor.currentIndexChanged.connect(self._anchor_changed)
        self.w_size.valueChanged.connect(self._size_changed)
        self.w_width.valueChanged.connect(lambda v: self._set("width", v / self.lcd[0]))
        self.w_label.editingFinished.connect(lambda: self._set("label", self.w_label.text()))
        self.w_text.editingFinished.connect(lambda: self._set("text", self.w_text.text().replace("\\n", "\n")))
        self.w_format.currentTextChanged.connect(lambda t: self._set("format", t))
        for key, w in (("show_label", self.w_show_label), ("show_unit", self.w_show_unit), ("uppercase", self.w_upper),
                       ("bold", self.w_bold), ("italic", self.w_italic), ("shadow", self.w_shadow)):
            w.toggled.connect(lambda on, key=key: self._set(key, on))
        for key, w in (("color", self.w_color), ("label_color", self.w_label_color), ("shadow_color", self.w_shadow_color),
                       ("warn_color", self.w_warn_color)):
            w.changed.connect(lambda c, key=key: self._set(key, c))
        self.w_accent.changed.connect(lambda c: (self.w_accent_auto.setChecked(False), self._set("accent", c)))
        self.w_accent_auto.toggled.connect(lambda on: self._set("accent", None if on else self.w_accent.color))
        self.w_track.changed.connect(lambda c: (self.w_track_auto.setChecked(False), self._set("track", c)))
        self.w_track_auto.toggled.connect(self._track_auto_toggled)
        self.w_warn.valueChanged.connect(lambda v: self._set("warn_above", None if v < 0 else v))
        self.w_ring.valueChanged.connect(self._ring_changed)
        self.w_font.currentIndexChanged.connect(lambda: self._set("font", self.w_font.currentData() or ""))
        self._sync_props()

    # state -----------------------------------------------------------------
    def load(self, spec: dict, lcd: tuple[int, int]) -> None:
        self._loading = True
        self.lcd = lcd
        mods = spec.get("modules")
        self.mods = copy.deepcopy(mods) if isinstance(mods, list) else None
        self.bg_path.setText(spec.get("bg_path") or "")
        self.bg_dim.setValue(int(spec.get("bg_dim") or 0))
        self._select_font(self.font_combo, spec.get("font") or "")
        self._loading = False
        self.refresh()
        self.list.setCurrentRow(0 if self.list.count() else -1)

    def set_lcd(self, lcd: tuple[int, int]) -> None:
        if lcd != self.lcd:
            self.lcd = lcd
            self._bg_cache = None
            self.refresh()

    def modules(self) -> list[dict] | None:
        return copy.deepcopy(self.mods)

    def background(self) -> tuple[str, int]:
        return self.bg_path.text().strip(), self.bg_dim.value()

    def font_family(self) -> str:
        return self.font_combo.currentData() or ""

    @staticmethod
    def _select_font(combo: QComboBox, key: str) -> None:
        i = combo.findData(key)
        if i < 0:  # a family typed into the config by hand
            combo.addItem(key, key)
            i = combo.count() - 1
        combo.setCurrentIndex(i)

    def _ring_changed(self, v: int) -> None:
        shown, i = self._shown(), self.list.currentRow()
        if self._loading or not 0 <= i < len(shown):
            return
        diameter = max(1.0, shown[i]["size"] * self.lcd[1])
        self._set("ring", None if v <= 0 else round(v / diameter, 4))

    def _show_ring(self, m: dict) -> None:
        """Ring thickness in screen pixels (0 shows as Auto)."""
        was, self._loading = self._loading, True
        self.w_ring.setValue(0 if m["ring"] is None else round(m["ring"] * m["size"] * self.lcd[1]))
        self._loading = was

    def _shown(self) -> list[dict]:
        return layout.modules_for(self.lcd, self.spec_fn())

    def _materialize(self) -> None:
        """First edit of the classic layout: copy it into an explicit module list."""
        if self.mods is None:
            spec = dict(self.spec_fn())
            spec["modules"] = None
            self.mods = layout.default_modules(self.lcd, spec)

    # rendering -------------------------------------------------------------
    def _background_frame(self, spec: dict) -> Image.Image | None:
        path = os.path.expanduser(spec.get("bg_path") or "")
        kind = layout.background_kind(path)
        if not kind:
            return None
        key = (path, self.lcd, os.path.getmtime(path) if os.path.exists(path) else 0)
        if self._bg_cache and self._bg_cache[0] == key:
            return self._bg_cache[1]
        bgc = parse_color(spec.get("background") or "#05070c")
        img = None
        try:
            if kind == "video":
                src = render.VideoSource(path, self.lcd, 1)
                try:
                    img = src.next({})[0]
                finally:
                    src.close()
            else:
                with Image.open(path) as im:
                    im.seek(0)
                    img = render.fit(im.copy(), self.lcd, bgc)
        except Exception:  # noqa: BLE001 - preview falls back to the colour
            img = None
        self._bg_cache = (key, img)
        return img

    def refresh(self) -> None:
        if self._loading:
            return
        spec = dict(self.spec_fn())
        bg = self._background_frame(spec)
        if bg is None:
            ground = Image.new("RGB", self.lcd, parse_color(spec.get("background") or "#05070c"))
        else:
            ground = layout.dimmed(bg, float(spec.get("bg_dim") or 0))
        overlay, boxes = layout.render_overlay(self.lcd, spec, self.values, ground=ground)
        self._ground, self._boxes = ground, boxes
        img = layout.compose(ground, overlay)
        shown = layout.modules_for(self.lcd, spec)
        self.canvas.set_frame(img, boxes, shown, self.lcd)
        row = self.list.currentRow()
        titles = [_module_title(m) for m in shown]
        if [self.list.item(i).text() for i in range(self.list.count())] != titles:
            self.list.blockSignals(True)
            self.list.clear()
            self.list.addItems(titles)
            self.list.setCurrentRow(min(row, len(titles) - 1))
            self.list.blockSignals(False)
        self.canvas.current = self.list.currentRow()

    def set_values(self, values: dict) -> None:
        self.values = values
        if self.canvas._drag is None:
            self.refresh()

    def _emit(self) -> None:
        if not self._loading:
            self.refresh()
            self.changed.emit()

    # module operations -----------------------------------------------------
    def _set(self, key, value) -> None:
        i = self.list.currentRow()
        if self._loading or i < 0:
            return
        self._materialize()
        if i >= len(self.mods):
            return
        self.mods[i][key] = value
        self._emit()

    def _size_changed(self, v: int) -> None:
        self._set("size", v / self.lcd[1])
        shown, i = self._shown(), self.list.currentRow()
        if not self._loading and 0 <= i < len(shown):
            self._show_ring(shown[i])  # the ring scales with the gauge

    def _select(self, row: int) -> None:
        self.canvas.current = row
        self.canvas.update()
        self._sync_props()

    def _canvas_select(self, i: int) -> None:
        self.list.setCurrentRow(i)
        self._sync_props()

    def _canvas_move(self, i: int, x: float, y: float) -> None:
        self._materialize()
        x, y = min(1.0, max(0.0, x)), min(1.0, max(0.0, y))  # keep the anchor on the screen
        self.mods[i]["x"], self.mods[i]["y"] = round(x, 4), round(y, 4)
        self._emit()
        self._loading = True
        self.w_x.setValue(round(x * self.lcd[0]))
        self.w_y.setValue(round(y * self.lcd[1]))
        self._loading = False

    def _canvas_resize(self, i: int, k: float) -> None:
        self._materialize()
        m = layout.normalize_module(self.mods[i])
        self.mods[i]["size"] = round(max(0.01, m["size"] * k), 4)
        if m["type"] == "bar":
            self.mods[i]["width"] = round(max(0.02, m["width"] * k), 4)
        self._emit()
        self._sync_props()

    def _add(self, t: str) -> None:
        self._materialize()
        m = copy.deepcopy(layout.NEW_MODULE[t])
        m.update({"x": 0.5, "y": 0.5, "anchor": "mm"})
        self.mods.append(m)
        self._emit()
        self.list.setCurrentRow(len(self.mods) - 1)

    def _duplicate(self) -> None:
        i = self.list.currentRow()
        if i < 0:
            return
        self._materialize()
        m = copy.deepcopy(self.mods[i])
        m["x"] = layout.normalize_module(m)["x"] + 0.03
        m["y"] = layout.normalize_module(m)["y"] + 0.03
        self.mods.append(m)
        self._emit()
        self.list.setCurrentRow(len(self.mods) - 1)

    def _remove(self, i: int) -> None:
        if i < 0:
            return
        self._materialize()
        if i < len(self.mods):
            del self.mods[i]
        self._emit()
        self.list.setCurrentRow(min(i, len(self.mods) - 1))
        self._sync_props()

    def _reorder(self, d: int) -> None:
        i = self.list.currentRow()
        self._materialize()
        j = i + d
        if 0 <= i < len(self.mods) and 0 <= j < len(self.mods):
            self.mods[i], self.mods[j] = self.mods[j], self.mods[i]
            self._emit()
            self.list.setCurrentRow(j)

    def _auto_track_hex(self, i: int, m: dict) -> str:
        """The colour the automatic track has right now, to show on the swatch."""
        accent = layout._color(m["accent"], layout._color(self.spec_fn().get("accent"), "#00d1ff"))
        ground = getattr(self, "_ground", None)
        boxes = getattr(self, "_boxes", None) or []
        under = None
        if ground is not None and 0 <= i < len(boxes) and boxes[i][2] > boxes[i][0]:
            x0, y0, x1, y1 = boxes[i]
            box = (max(0, x0), max(0, y0), min(ground.width, x1), min(ground.height, y1))
            if box[2] > box[0] and box[3] > box[1]:
                under = ground.crop(box).resize((1, 1), Image.BOX).getpixel((0, 0))
        r, g, b = layout.track_color(accent, under)
        return f"#{r:02x}{g:02x}{b:02x}"

    def _track_auto_toggled(self, on: bool) -> None:
        if self._loading:
            return
        self._set("track", None if on else self.w_track.color)
        if on:
            i = self.list.currentRow()
            if 0 <= i < len(self.mods or []):
                self.w_track.set_color(self._auto_track_hex(i, layout.normalize_module(self.mods[i])))

    def _preset(self, key: str) -> None:
        self.mods = layout.preset_modules(key)
        self._emit()
        self.list.setCurrentRow(0 if self.list.count() else -1)
        self._sync_props()

    def _type_changed(self) -> None:
        i = self.list.currentRow()
        t = self.w_type.currentData()
        if self._loading or i < 0:
            return
        self._materialize()
        old = self.mods[i]
        if old.get("type") == t:
            return
        new = copy.deepcopy(layout.NEW_MODULE[t])
        for k in ("x", "y", "anchor", "metric", "color", "label_color", "accent", "shadow", "shadow_color"):
            if k in old:
                new[k] = old[k]
        self.mods[i] = new
        self._emit()
        self._sync_props()

    def _metric_changed(self) -> None:
        data = self.w_metric.currentData()
        text = self.w_metric.currentText().strip()
        if self.w_metric.findText(text) < 0 and text:
            data = text  # typed: an hwmon:... key
        if data:
            self._set("metric", data)

    def _anchor_changed(self) -> None:
        """Keep the module where it is on screen; only the reference point moves."""
        i = self.list.currentRow()
        if self._loading or i < 0:
            return
        self._materialize()
        boxes = self.canvas.boxes
        if i < len(boxes):
            m = layout.normalize_module({**self.mods[i], "anchor": self.w_anchor.currentData()})
            self.mods[i]["anchor"] = m["anchor"]
            self.mods[i]["x"], self.mods[i]["y"] = (round(v, 4) for v in layout.anchor_point(m, boxes[i], self.lcd))
        self._emit()
        self._sync_props()

    def _browse_bg(self) -> None:
        path, _ = QFileDialog.getOpenFileName(
            self, "Background", os.path.expanduser("~"),
            "Images, GIFs and videos (*.png *.jpg *.jpeg *.webp *.bmp *.gif *.mp4 *.mkv *.webm *.mov *.avi *.m4v);;All files (*)")
        if path:
            self.bg_path.setText(path)
            self._bg_changed()

    def _bg_changed(self) -> None:
        self._bg_cache = None
        self._emit()

    # property panel ----------------------------------------------------------
    def _sync_props(self) -> None:
        shown = self._shown() if self.spec_fn else []
        i = self.list.currentRow()
        on = 0 <= i < len(shown)
        for r in range(self.f.rowCount()):
            for role in (QFormLayout.LabelRole, QFormLayout.FieldRole):
                it = self.f.itemAt(r, role)
                if it and it.widget():
                    it.widget().setEnabled(on)
                elif it and it.layout():
                    for k in range(it.layout().count()):
                        w = it.layout().itemAt(k).widget()
                        if w:
                            w.setEnabled(on)
        if not on:
            return
        m = shown[i]
        t = m["type"]
        self._loading = True
        try:
            self.w_type.setCurrentIndex(self.w_type.findData(t))
            self.w_style.clear()
            for k, v in layout.STYLES[t].items():
                self.w_style.addItem(v, k)
            self.w_style.setCurrentIndex(max(0, self.w_style.findData(m["style"])))
            idx = self.w_metric.findData(m["metric"])
            if idx < 0:
                self.w_metric.addItem(m["metric"], m["metric"])
                idx = self.w_metric.count() - 1
            self.w_metric.setCurrentIndex(idx)
            self.w_x.setValue(round(m["x"] * self.lcd[0]))
            self.w_y.setValue(round(m["y"] * self.lcd[1]))
            self.w_anchor.setCurrentIndex(self.w_anchor.findData(m["anchor"]))
            self.w_size.setValue(round(m["size"] * self.lcd[1]))
            self.w_width.setValue(round(m["width"] * self.lcd[0]))
            self.w_label.setText(m["label"])
            self.w_text.setText(m["text"].replace("\n", "\\n"))
            self.w_format.setCurrentText(m["format"])
            self.w_show_label.setChecked(m["show_label"])
            self.w_show_unit.setChecked(m["show_unit"])
            self.w_upper.setChecked(bool(m["uppercase"]))
            self.w_bold.setChecked(bool(m["bold"]))
            self.w_italic.setChecked(bool(m["italic"]))
            self._select_font(self.w_font, m["font"])
            self.w_ring.setValue(0 if m["ring"] is None else round(m["ring"] * m["size"] * self.lcd[1]))
            self.w_shadow.setChecked(bool(m["shadow"]))
            self.w_color.set_color(m["color"])
            self.w_label_color.set_color(m["label_color"])
            screen_accent = self.spec_fn().get("accent") or "#00d1ff"
            self.w_accent.set_color(m["accent"] or screen_accent)
            self.w_accent_auto.setChecked(m["accent"] is None)
            self.w_track.set_color(m["track"] or self._auto_track_hex(i, m))
            self.w_track_auto.setChecked(not m["track"])
            self.w_shadow_color.set_color(m["shadow_color"])
            self.w_warn.setValue(-1 if m["warn_above"] is None else int(m["warn_above"]))
            self.w_warn_color.set_color(m["warn_color"])
        finally:
            self._loading = False
        sensor = t in ("gauge", "value", "bar")
        self.w_metric.setEnabled(sensor)
        self.w_label.setEnabled(sensor)
        self.w_show_label.setEnabled(sensor)
        self.w_show_unit.setEnabled(sensor)
        self.w_upper.setEnabled(sensor)
        self.w_warn.setEnabled(sensor)
        self.w_warn_color.setEnabled(sensor)
        self.w_label_color.setEnabled(sensor)
        # rows that mean nothing for this kind of module are hidden, the rest greyed out
        for w, show in ((self.w_metric, sensor), (self.w_label, sensor), (self.w_text, t == "text"),
                        (self.w_format, t == "clock" and m["style"] == "digital"), (self.w_warn_row, sensor)):
            self.props_form.setRowVisible(w, show)
        self.w_width.setVisible(t == "bar")
        self.width_label.setVisible(t == "bar")
        self.w_color.setEnabled(t != "line")
        texty = t not in ("line",) and not (t == "clock" and m["style"] == "analog")
        self.w_bold.setEnabled(texty)
        self.w_italic.setEnabled(texty)
        self.props_form.setRowVisible(self.w_font, texty)
        self.w_ring.setVisible(t == "gauge")
        self.props_form.setRowVisible(self.w_track_row, t in ("gauge", "bar"))
        self.ring_label.setVisible(t == "gauge")
        self.w_shadow.setEnabled(t != "line")
