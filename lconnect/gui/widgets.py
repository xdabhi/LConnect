"""Custom Qt widgets: fan curve editor, LED preview strip, color buttons, cards."""

from __future__ import annotations

import time

from PySide6.QtCore import QPointF, QRectF, Qt, QTimer, Signal
from PySide6.QtGui import QBrush, QColor, QFont, QPainter, QPainterPath, QPen
from PySide6.QtWidgets import (
    QColorDialog,
    QFrame,
    QHBoxLayout,
    QLabel,
    QPushButton,
    QSizePolicy,
    QVBoxLayout,
    QWidget,
)

from .. import effects
from . import theme


class CurveEditor(QWidget):
    """Drag points to edit a temperature -> duty curve.

    Double-click empty space to add a point, right-click a point to remove it.
    """

    changed = Signal(list)

    T_MIN, T_MAX = 20.0, 100.0

    def __init__(self, parent=None) -> None:
        super().__init__(parent)
        self.points: list[list[float]] = [[30, 30], [60, 60], [80, 100]]
        self.current: float | None = None
        self.unit = "°C"
        self._drag: int | None = None
        self.setMinimumHeight(260)
        self.setMouseTracking(True)
        self.setSizePolicy(QSizePolicy.Expanding, QSizePolicy.Expanding)

    def set_points(self, pts: list[list[float]]) -> None:
        self.points = sorted([list(map(float, p)) for p in pts]) or [[30, 30], [80, 100]]
        self.update()

    def set_current(self, temp: float | None) -> None:
        self.current = temp
        self.update()

    # geometry
    def _area(self) -> QRectF:
        return QRectF(48, 14, self.width() - 64, self.height() - 46)

    def _to_px(self, t: float, d: float) -> QPointF:
        a = self._area()
        x = a.left() + (t - self.T_MIN) / (self.T_MAX - self.T_MIN) * a.width()
        y = a.bottom() - d / 100 * a.height()
        return QPointF(x, y)

    def _from_px(self, p: QPointF) -> tuple[float, float]:
        a = self._area()
        t = self.T_MIN + (p.x() - a.left()) / a.width() * (self.T_MAX - self.T_MIN)
        d = (a.bottom() - p.y()) / a.height() * 100
        return round(max(self.T_MIN, min(self.T_MAX, t))), round(max(0, min(100, d)))

    def _hit(self, pos) -> int | None:
        for i, (t, d) in enumerate(self.points):
            if (self._to_px(t, d) - QPointF(pos)).manhattanLength() < 14:
                return i
        return None

    def paintEvent(self, _ev) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        a = self._area()
        p.fillRect(self.rect(), theme.color("input"))
        grid = QPen(theme.color("grid"), 1)
        p.setFont(QFont(self.font().family(), 8))
        for d in range(0, 101, 20):
            pt = self._to_px(self.T_MIN, d)
            p.setPen(grid)
            p.drawLine(QPointF(a.left(), pt.y()), QPointF(a.right(), pt.y()))
            p.setPen(theme.color("muted"))
            p.drawText(QRectF(0, pt.y() - 8, 42, 16), Qt.AlignRight | Qt.AlignVCenter, f"{d}%")
        for t in range(int(self.T_MIN), int(self.T_MAX) + 1, 10):
            pt = self._to_px(t, 0)
            p.setPen(grid)
            p.drawLine(QPointF(pt.x(), a.top()), QPointF(pt.x(), a.bottom()))
            p.setPen(theme.color("muted"))
            p.drawText(QRectF(pt.x() - 20, a.bottom() + 4, 40, 16), Qt.AlignCenter, f"{t}{self.unit}")
        pts = sorted(self.points)
        path = QPainterPath(self._to_px(self.T_MIN, pts[0][1]))
        for t, d in pts:
            path.lineTo(self._to_px(t, d))
        path.lineTo(self._to_px(self.T_MAX, pts[-1][1]))
        fill = QPainterPath(path)
        fill.lineTo(self._to_px(self.T_MAX, 0))
        fill.lineTo(self._to_px(self.T_MIN, 0))
        accent = theme.color("accent")
        c = QColor(accent)
        c.setAlpha(40)
        p.fillPath(fill, c)
        p.setPen(QPen(accent, 2.5))
        p.drawPath(path)
        p.setBrush(QBrush(theme.color("handle")))
        p.setPen(QPen(accent, 2))
        for t, d in pts:
            p.drawEllipse(self._to_px(t, d), 6, 6)
        if self.current is not None:
            from ..config import interpolate

            x = self._to_px(max(self.T_MIN, min(self.T_MAX, self.current)), 0).x()
            p.setPen(QPen(theme.color("marker"), 1.5, Qt.DashLine))
            p.drawLine(QPointF(x, a.top()), QPointF(x, a.bottom()))
            duty = interpolate(pts, self.current)
            p.setPen(theme.color("marker"))
            p.drawText(QRectF(x + 6, a.top(), 140, 16), Qt.AlignLeft, f"{self.current:.0f}{self.unit} → {duty:.0f}%")
        p.end()

    def mousePressEvent(self, ev) -> None:
        i = self._hit(ev.position())
        if ev.button() == Qt.RightButton and i is not None and len(self.points) > 2:
            self.points.pop(i)
            self._emit()
        elif ev.button() == Qt.LeftButton:
            self._drag = i

    def mouseDoubleClickEvent(self, ev) -> None:
        if self._hit(ev.position()) is None:
            self.points.append(list(self._from_px(ev.position())))
            self._emit()

    def mouseMoveEvent(self, ev) -> None:
        if self._drag is not None:
            self.points[self._drag] = list(self._from_px(ev.position()))
            self.update()
        else:
            self.setCursor(Qt.PointingHandCursor if self._hit(ev.position()) is not None else Qt.ArrowCursor)

    def mouseReleaseEvent(self, _ev) -> None:
        if self._drag is not None:
            self._drag = None
            self._emit()

    def _emit(self) -> None:
        self.points.sort()
        self.update()
        self.changed.emit([list(p) for p in self.points])


class LedPreview(QWidget):
    """Animated preview of an effect spec on a device's LED zones (drawn as rings)."""

    def __init__(self, parent=None) -> None:
        super().__init__(parent)
        self.spec: dict = {"effect": "rainbow"}
        self.zones: list[int] = [24, 24, 24]
        self.setMinimumHeight(140)
        self._t0 = time.monotonic()
        self._timer = QTimer(self)
        self._timer.timeout.connect(self.update)
        self._timer.start(40)

    def set(self, spec: dict, zones: list[int]) -> None:
        self.spec, self.zones = spec, zones or [24]
        self.update()

    def paintEvent(self, _ev) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.fillRect(self.rect(), theme.color("canvas"))
        colors = effects.frame(self.spec, time.monotonic() - self._t0, self.zones)
        zones = self.zones[:8]
        n = len(zones)
        size = min(self.height() - 20, (self.width() - 20) / max(1, n) - 10)
        if size <= 10:
            return
        idx = 0
        import math

        for zi, count in enumerate(zones):
            cx = 10 + (self.width() - 20) / n * (zi + 0.5)
            cy = self.height() / 2
            r = size / 2 - 6
            if count > 40 and n == 1:  # long strip
                w = self.width() - 40
                for i in range(count):
                    c = colors[idx + i]
                    p.setBrush(QColor(*c))
                    p.setPen(Qt.NoPen)
                    p.drawRoundedRect(QRectF(20 + i * w / count, cy - 12, max(2, w / count - 2), 24), 2, 2)
            else:
                for i in range(count):
                    a = 2 * math.pi * i / count - math.pi / 2
                    c = colors[idx + i]
                    p.setBrush(QColor(*c))
                    p.setPen(Qt.NoPen)
                    p.drawEllipse(QPointF(cx + r * math.cos(a), cy + r * math.sin(a)), max(3, size / 22), max(3, size / 22))
            idx += count
        p.end()


class ColorButton(QPushButton):
    changed = Signal(str)

    def __init__(self, color: str = "#ff0000", parent=None) -> None:
        super().__init__(parent)
        self.setFixedSize(36, 28)
        self.set_color(color)
        self.clicked.connect(self._pick)

    def set_color(self, color: str) -> None:
        self.color = color
        self.update()

    def paintEvent(self, _ev) -> None:
        # Painted by hand rather than with a per-button stylesheet, so the border
        # follows the theme and the fill is exactly the chosen colour.
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        border = theme.color("accent") if self.underMouse() and self.isEnabled() else theme.color("swatch_border")
        fill = QColor(self.color)
        if not self.isEnabled():
            fill.setAlpha(90)
        p.setPen(QPen(border, 2))
        p.setBrush(fill)
        p.drawRoundedRect(QRectF(self.rect()).adjusted(1, 1, -1, -1), 6, 6)
        p.end()

    def enterEvent(self, ev) -> None:
        self.update()
        super().enterEvent(ev)

    def leaveEvent(self, ev) -> None:
        self.update()
        super().leaveEvent(ev)

    def _pick(self) -> None:
        c = QColorDialog.getColor(QColor(self.color), self, "Pick a colour")
        if c.isValid():
            self.set_color(c.name())
            self.changed.emit(c.name())


class SwatchButton(QPushButton):
    """A round preset-colour button, painted so its ring follows the theme."""

    def __init__(self, color: str, size: int = 24, parent=None) -> None:
        super().__init__(parent)
        self.color = color
        self.setFixedSize(size, size)
        self.setCursor(Qt.PointingHandCursor)

    def paintEvent(self, _ev) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        ring = theme.color("accent") if self.underMouse() else theme.color("swatch_border")
        p.setPen(QPen(ring, 1.5))
        p.setBrush(QColor(self.color))
        p.drawEllipse(QRectF(self.rect()).adjusted(1, 1, -1, -1))
        p.end()

    def enterEvent(self, ev) -> None:
        self.update()
        super().enterEvent(ev)

    def leaveEvent(self, ev) -> None:
        self.update()
        super().leaveEvent(ev)


class Card(QFrame):
    def __init__(self, title: str, parent=None) -> None:
        super().__init__(parent)
        self.setObjectName("card")
        lay = QVBoxLayout(self)
        lay.setContentsMargins(16, 12, 16, 12)
        self.title = QLabel(title)
        self.title.setObjectName("cardTitle")
        lay.addWidget(self.title)
        self.body = QVBoxLayout()
        lay.addLayout(self.body)


class StatTile(QFrame):
    def __init__(self, label: str, unit: str = "", parent=None) -> None:
        super().__init__(parent)
        self.setObjectName("tile")
        lay = QVBoxLayout(self)
        lay.setContentsMargins(14, 10, 14, 10)
        self.label = QLabel(label.upper())
        self.label.setObjectName("tileLabel")
        row = QHBoxLayout()
        self.value = QLabel("--")
        self.value.setObjectName("tileValue")
        self.unit = QLabel(unit)
        self.unit.setObjectName("tileUnit")
        row.addWidget(self.value)
        row.addWidget(self.unit, alignment=Qt.AlignBottom)
        row.addStretch()
        lay.addWidget(self.label)
        lay.addLayout(row)

    def set(self, v: float | None, fmt: str = "{:.0f}") -> None:
        self.value.setText("--" if v is None else fmt.format(v))


class Mc3Preview(QWidget):
    """Live preview of the Thermalright MC-3 Digital's four digits, drawn from
    the same mask and colours the daemon sends."""

    # segment rectangles of one digit in a 40 x 70 box: a b c d e f g
    _SEGS = ((6, 0, 28, 6), (34, 5, 6, 28), (34, 37, 6, 28), (6, 64, 28, 6), (0, 37, 6, 28), (0, 5, 6, 28), (6, 32, 28, 6))

    def __init__(self, parent=None) -> None:
        super().__init__(parent)
        from ..devices import thermalright as tr

        self._tr = tr
        self.spec: dict = dict(tr.DEFAULT_SPEC)
        self.values: dict = {}
        self.global_spec: dict | None = None
        self._renderer = tr.ColorRenderer()
        self.setMinimumHeight(150)
        self._t0 = time.monotonic()
        self._timer = QTimer(self)
        self._timer.timeout.connect(self.update)
        self._timer.start(50)

    def set(self, spec: dict, values: dict | None = None, global_spec: dict | None = None) -> None:
        self.spec = spec
        if values is not None:
            self.values = values
        self.global_spec = global_spec
        self.update()

    def frame(self, t: float) -> list[tuple[int, int, int]]:
        tr = self._tr
        groups = len(tr.MC3_GROUPS)
        sync = None
        if self.spec.get("mode") == "sync":
            g = self.global_spec
            sync = effects.frame(g, t, [groups]) if g and g.get("effect") not in (None, "none") else [(255, 255, 255)] * groups
        mask = tr.display_mask(tr.display_source(self.spec, t), self.values, self.spec.get("unit", "C"))
        return tr.compose(mask, self._renderer.group_colors(self.spec, t, self.values, groups, sync))

    def paintEvent(self, _ev) -> None:
        tr = self._tr
        colors = self.frame(time.monotonic() - self._t0)
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.fillRect(self.rect(), theme.color("canvas"))
        scale = min((self.width() - 20) / 300, (self.height() - 20) / 100)
        ox = (self.width() - 300 * scale) / 2
        oy = (self.height() - 100 * scale) / 2
        body = QRectF(ox, oy, 300 * scale, 100 * scale)
        p.setBrush(QColor("#000000"))
        p.setPen(QPen(QColor("#222a35"), 2))
        p.drawRoundedRect(body, 14 * scale, 14 * scale)
        dark = QColor("#1a1d22")

        def lit(i):
            c = colors[i]
            return QColor(*c) if any(c) else dark

        p.setPen(Qt.NoPen)
        for d, leds in enumerate(tr.MC3_DIGITS):
            dx = ox + (24 + d * 56) * scale
            dy = oy + 15 * scale
            for (x, y, w, h), led in zip(self._SEGS, leds):
                p.setBrush(lit(led))
                p.drawRoundedRect(QRectF(dx + x * scale, dy + y * scale, w * scale, h * scale), 2 * scale, 2 * scale)
        # degree dot above the gap before the last digit, then MT and G
        p.setBrush(lit(tr.IND_DEGREE))
        p.drawEllipse(QPointF(ox + 186 * scale, oy + 10 * scale), 4 * scale, 4 * scale)
        f = QFont()
        f.setPixelSize(max(8, int(18 * scale)))
        f.setBold(True)
        p.setFont(f)
        for idx, label, y in ((tr.IND_MT, "MT", 38), (tr.IND_G, "G", 74)):
            p.setPen(lit(idx))
            p.drawText(QPointF(ox + 250 * scale, oy + y * scale), label)
        p.end()
