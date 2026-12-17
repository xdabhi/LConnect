"""Light and dark themes for the LConnect window.

The theme is a choice of "system", "dark" or "light". "system" follows the
desktop's colour-scheme preference (Qt, the XDG desktop portal, GTK settings)
and falls back to dark, which is how LConnect has always looked.

The choice is a GUI preference, so it lives in gui.json next to config.json
rather than in the daemon's config (which the NixOS module may manage).
``LCONNECT_THEME`` overrides it for one run.

Only the functions that build Qt objects import PySide6, so the rest can be
tested without a display or without PySide6 installed.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

CHOICES = ("system", "dark", "light")
LABELS = {"system": "Follow the desktop", "dark": "Dark", "light": "Light"}

# Colour tokens. Every colour the GUI draws comes from one of these.
DARK: dict[str, str] = {
    "window": "#0d1117",        # page background
    "nav": "#090c10",           # sidebar
    "nav_selected": "#151b24",
    "card": "#131922",          # cards and stat tiles
    "input": "#11151c",         # line edits, combo boxes, lists
    "button": "#1b2430",
    "button_hover": "#222d3b",
    "border": "#222a35",
    "border_strong": "#2d3848",
    "swatch_border": "#3a4250",
    "text": "#e6e9ef",
    "text_strong": "#ffffff",
    "muted": "#8892a0",
    "disabled": "#5a6472",
    "accent": "#00d1ff",        # highlights, selected text, curve
    "accent_button": "#00a7cc",  # primary button and slider fill
    "accent_button_hover": "#00d1ff",
    "on_accent": "#001018",     # text on the primary button
    "selection": "#1b2430",     # selected list row
    "banner_bg": "#3a1d1d",
    "banner_border": "#7a3030",
    "banner_text": "#ffd0d0",
    "warning": "#ffb86b",
    "error": "#ff7b7b",
    "marker": "#ff9f43",        # current temperature on the fan curve
    "grid": "#2a313d",
    "canvas": "#0b0e13",        # behind the LCD preview and LED rings
    "handle": "#ffffff",        # curve points, slider knob
    "tooltip": "#1b2430",
    "guide": "#ff4fd8",         # snapping guides in the layout editor
    "box": "rgba(255,255,255,70)",  # unselected module outline
}

LIGHT: dict[str, str] = {
    "window": "#f4f6f9",
    "nav": "#e8ecf1",
    "nav_selected": "#ffffff",
    "card": "#ffffff",
    "input": "#ffffff",
    "button": "#eef1f5",
    "button_hover": "#e3e8ee",
    "border": "#dde2e8",
    "border_strong": "#c5ccd6",
    "swatch_border": "#9aa3b0",
    "text": "#1d232c",
    "text_strong": "#0b0f14",
    "muted": "#5d6775",
    "disabled": "#a3abb6",
    "accent": "#0087a8",
    "accent_button": "#0096bd",
    "accent_button_hover": "#00a9d4",
    "on_accent": "#ffffff",
    "selection": "#dcf3f9",
    "banner_bg": "#fdecec",
    "banner_border": "#e5a3a3",
    "banner_text": "#8a1f1f",
    "warning": "#b25e00",
    "error": "#c62828",
    "marker": "#e07000",
    "grid": "#e1e5ea",
    "canvas": "#1a1f27",        # stays dark: LCD and LED previews read as hardware
    "handle": "#ffffff",
    "tooltip": "#ffffff",
    "guide": "#d6249f",
    "box": "rgba(255,255,255,90)",
}

THEMES = {"dark": DARK, "light": LIGHT}

STYLE_TEMPLATE = """
* {{ font-size: 13px; color: {text}; }}
QMainWindow, QDialog, QWidget#page, QScrollArea, QScrollArea > QWidget > QWidget {{ background: {window}; }}
QListWidget#nav {{ background: {nav}; border: none; padding-top: 12px; outline: none; }}
QListWidget#nav::item {{ padding: 12px 18px; border-left: 3px solid transparent; }}
QListWidget#nav::item:selected {{ background: {nav_selected}; border-left: 3px solid {accent}; color: {text_strong}; }}
QListWidget {{ background: {input}; border: 1px solid {border}; border-radius: 8px; outline: none; }}
QListWidget::item {{ padding: 8px; }}
QListWidget::item:selected {{ background: {selection}; color: {accent}; }}
QListWidget::item:disabled {{ color: {disabled}; }}
QFrame#card, QFrame#tile {{ background: {card}; border: 1px solid {border}; border-radius: 12px; }}
QLabel#cardTitle {{ font-size: 15px; font-weight: 600; color: {text_strong}; }}
QLabel#tileLabel {{ color: {muted}; font-size: 11px; font-weight: 600; letter-spacing: 1px; }}
QLabel#tileValue {{ font-size: 30px; font-weight: 700; color: {text_strong}; }}
QLabel#tileUnit {{ color: {accent}; font-size: 14px; padding-bottom: 5px; }}
QLabel#h1 {{ font-size: 22px; font-weight: 700; color: {text_strong}; }}
QLabel#muted {{ color: {muted}; }}
QLabel#warning {{ color: {warning}; }}
QLabel#banner {{ background: {banner_bg}; border: 1px solid {banner_border}; border-radius: 8px; padding: 10px; color: {banner_text}; }}
QLabel:disabled, QCheckBox:disabled {{ color: {disabled}; }}
QPushButton {{ background: {button}; border: 1px solid {border_strong}; border-radius: 8px; padding: 7px 14px; }}
QPushButton:hover {{ border-color: {accent}; background: {button_hover}; }}
QPushButton:disabled {{ color: {disabled}; border-color: {border}; }}
QPushButton#primary {{ background: {accent_button}; border: none; color: {on_accent}; font-weight: 700; }}
QPushButton#primary:hover {{ background: {accent_button_hover}; }}
QComboBox, QLineEdit, QSpinBox, QDoubleSpinBox {{ background: {input}; border: 1px solid {border_strong}; border-radius: 6px; padding: 5px 8px; }}
QComboBox:disabled, QLineEdit:disabled, QSpinBox:disabled, QDoubleSpinBox:disabled {{ color: {disabled}; border-color: {border}; }}
QComboBox:focus, QLineEdit:focus, QSpinBox:focus, QDoubleSpinBox:focus {{ border-color: {accent}; }}
QComboBox::drop-down {{ border: none; width: 22px; }}
QComboBox::down-arrow {{ image: url("{icons}/down.png"); width: 10px; height: 10px; }}
QComboBox::down-arrow:disabled {{ image: url("{icons}/down-disabled.png"); }}
QComboBox QAbstractItemView {{ background: {input}; border: 1px solid {border_strong}; selection-background-color: {selection}; selection-color: {accent}; outline: none; }}
QSpinBox::up-button, QSpinBox::down-button, QDoubleSpinBox::up-button, QDoubleSpinBox::down-button {{ background: transparent; border: none; width: 18px; }}
QSpinBox::up-arrow, QDoubleSpinBox::up-arrow {{ image: url("{icons}/up.png"); width: 9px; height: 9px; }}
QSpinBox::down-arrow, QDoubleSpinBox::down-arrow {{ image: url("{icons}/down.png"); width: 9px; height: 9px; }}
QSpinBox::up-arrow:disabled, QDoubleSpinBox::up-arrow:disabled {{ image: url("{icons}/up-disabled.png"); }}
QSpinBox::down-arrow:disabled, QDoubleSpinBox::down-arrow:disabled {{ image: url("{icons}/down-disabled.png"); }}
QCheckBox {{ spacing: 8px; }}
QCheckBox::indicator, QListWidget::indicator {{ width: 16px; height: 16px; border: 1px solid {border_strong}; border-radius: 4px; background: {input}; }}
QCheckBox::indicator:hover, QListWidget::indicator:hover {{ border-color: {accent}; }}
QCheckBox::indicator:checked, QListWidget::indicator:checked {{ background: {accent_button}; border-color: {accent_button}; image: url("{icons}/check.png"); }}
QCheckBox::indicator:disabled, QListWidget::indicator:disabled {{ background: {window}; border-color: {border}; }}
QCheckBox::indicator:checked:disabled, QListWidget::indicator:checked:disabled {{ background: {disabled}; border-color: {disabled}; }}
QRadioButton {{ spacing: 8px; }}
QRadioButton:disabled {{ color: {disabled}; }}
QRadioButton::indicator {{ width: 16px; height: 16px; border: 1px solid {border_strong}; border-radius: 9px; background: {input}; }}
QRadioButton::indicator:hover {{ border-color: {accent}; }}
QRadioButton::indicator:checked {{ border: 5px solid {accent_button}; background: {handle}; width: 8px; height: 8px; }}
QRadioButton::indicator:disabled {{ background: {window}; border-color: {border}; }}
QTableWidget {{ background: {input}; border: 1px solid {border}; border-radius: 8px; outline: none; gridline-color: {border}; selection-background-color: {selection}; selection-color: {accent}; }}
QTableWidget::item {{ padding: 6px 8px; border-bottom: 1px solid {border}; }}
QTableWidget::item:selected {{ background: {selection}; color: {accent}; }}
QHeaderView {{ background: {input}; border: none; }}
QHeaderView::section {{ background: {card}; color: {muted}; border: none; border-bottom: 1px solid {border_strong}; padding: 6px 8px; font-size: 11px; font-weight: 600; }}
QTableCornerButton::section {{ background: {card}; border: none; }}
QSlider::groove:horizontal {{ height: 6px; background: {border}; border-radius: 3px; }}
QSlider::sub-page:horizontal {{ background: {accent_button}; border-radius: 3px; }}
QSlider::sub-page:horizontal:disabled {{ background: {disabled}; }}
QSlider::handle:horizontal {{ background: {handle}; border: 1px solid {border_strong}; width: 16px; margin: -6px 0; border-radius: 8px; }}
QScrollBar:vertical, QScrollBar:horizontal {{ background: {window}; width: 10px; height: 10px; margin: 0; }}
QScrollBar::handle {{ background: {border_strong}; border-radius: 5px; min-height: 24px; min-width: 24px; }}
QScrollBar::add-line, QScrollBar::sub-line {{ width: 0; height: 0; }}
QScrollBar::add-page, QScrollBar::sub-page {{ background: none; }}
QMenu {{ background: {card}; border: 1px solid {border_strong}; padding: 4px; }}
QMenu::item {{ padding: 6px 22px; border-radius: 4px; }}
QMenu::item:selected {{ background: {selection}; color: {accent}; }}
QMenu::separator {{ height: 1px; background: {border}; margin: 4px 8px; }}
QToolTip {{ background: {tooltip}; color: {text}; border: 1px solid {border_strong}; padding: 4px 6px; }}
QStatusBar {{ background: {window}; color: {muted}; }}
QStatusBar::item {{ border: none; }}
"""

# Arrow and tick shapes on a 16x16 grid, drawn into PNGs for the stylesheet.
_ICONS = {
    "up": [(2, 10), (8, 4), (14, 10)],
    "down": [(2, 6), (8, 12), (14, 6)],
    "check": [(3, 8.5), (6.5, 12), (13, 4.5)],
}

_current: dict[str, str] = DARK
_current_name = "dark"
_manager: "ThemeManager | None" = None


# ---------------------------------------------------------------------------
# preference

def prefs_path() -> Path:
    from ..config import config_dir

    return config_dir() / "gui.json"


def normalise(choice: str | None) -> str | None:
    c = (choice or "").strip().lower()
    if c in ("auto", "follow", "desktop"):
        c = "system"
    return c if c in CHOICES else None


def load_choice() -> str:
    """The user's theme choice: $LCONNECT_THEME, then gui.json, then "system"."""
    env = normalise(os.environ.get("LCONNECT_THEME"))
    if env:
        return env
    try:
        data = json.loads(prefs_path().read_text())
        return normalise(data.get("theme")) or "system"
    except (OSError, ValueError, AttributeError):
        return "system"


def save_choice(choice: str) -> None:
    choice = normalise(choice) or "system"
    path = prefs_path()
    try:
        data = json.loads(path.read_text())
        if not isinstance(data, dict):
            data = {}
    except (OSError, ValueError):
        data = {}
    data["theme"] = choice
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".gui-", suffix=".json")
    with os.fdopen(fd, "w") as f:
        json.dump(data, f, indent=2)
    os.replace(tmp, path)


def env_overrides() -> bool:
    return normalise(os.environ.get("LCONNECT_THEME")) is not None


# ---------------------------------------------------------------------------
# what the desktop prefers

def scheme_from_portal_value(value) -> str | None:
    """org.freedesktop.appearance color-scheme: 1 = prefer dark, 2 = prefer light, 0 = no preference."""
    try:
        v = int(value)
    except (TypeError, ValueError):
        return None
    return {1: "dark", 2: "light"}.get(v)


def scheme_from_gtk(color_scheme: str | None = None, gtk_theme: str | None = None) -> str | None:
    """GNOME/GTK settings: color-scheme 'prefer-dark'/'prefer-light', or a theme name like 'Adwaita-dark'."""
    cs = (color_scheme or "").strip().strip("'\"").lower()
    if cs == "prefer-dark":
        return "dark"
    if cs == "prefer-light":
        return "light"
    theme = (gtk_theme or "").strip().strip("'\"").lower()
    if theme:
        return "dark" if "dark" in theme else None
    return None


def scheme_from_gtk_theme_env(value: str | None) -> str | None:
    """$GTK_THEME, e.g. 'Adwaita:dark' or 'Catppuccin-Mocha-Dark'."""
    v = (value or "").strip().lower()
    if not v:
        return None
    if v.endswith(":dark"):
        return "dark"
    if v.endswith(":light"):
        return "light"
    return "dark" if "dark" in v else None


def _qt_scheme() -> str | None:
    try:
        from PySide6.QtCore import Qt
        from PySide6.QtGui import QGuiApplication

        cs = QGuiApplication.styleHints().colorScheme()
    except Exception:  # noqa: BLE001 - old Qt or no application
        return None
    if cs == Qt.ColorScheme.Dark:
        return "dark"
    if cs == Qt.ColorScheme.Light:
        return "light"
    return None


def _portal_scheme() -> str | None:
    try:
        from PySide6.QtDBus import QDBusConnection, QDBusMessage
    except ImportError:
        return None
    bus = QDBusConnection.sessionBus()
    if not bus.isConnected():
        return None
    msg = QDBusMessage.createMethodCall("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                                        "org.freedesktop.portal.Settings", "ReadOne")
    msg.setArguments(["org.freedesktop.appearance", "color-scheme"])
    reply = bus.call(msg, timeout=500)
    if reply.type() != QDBusMessage.ReplyMessage or not reply.arguments():
        return None
    value = reply.arguments()[0]
    # PySide may hand back the variant unwrapped or as a QDBusVariant
    value = getattr(value, "variant", lambda: value)()
    return scheme_from_portal_value(value)


def _gtk_scheme() -> str | None:
    env = scheme_from_gtk_theme_env(os.environ.get("GTK_THEME"))
    if env:
        return env
    if not shutil.which("gsettings"):
        return None

    def get(key: str) -> str | None:
        try:
            r = subprocess.run(["gsettings", "get", "org.gnome.desktop.interface", key],
                               capture_output=True, text=True, timeout=1)
        except (OSError, subprocess.SubprocessError):
            return None
        return r.stdout.strip() if r.returncode == 0 else None

    return scheme_from_gtk(get("color-scheme"), get("gtk-theme"))


def system_scheme() -> str | None:
    """'dark', 'light', or None when the desktop doesn't say."""
    for probe in (_qt_scheme, _portal_scheme, _gtk_scheme):
        try:
            s = probe()
        except Exception:  # noqa: BLE001 - a broken probe must not stop the GUI
            s = None
        if s:
            return s
    return None


def resolve(choice: str, system: str | None) -> str:
    """The theme to draw for a choice. Without a desktop preference, "system" means dark."""
    choice = normalise(choice) or "system"
    if choice == "system":
        return system if system in THEMES else "dark"
    return choice


# ---------------------------------------------------------------------------
# applying it

def manager() -> "ThemeManager | None":
    """The running app's ThemeManager, if the GUI made one."""
    return _manager


def tokens(name: str | None = None) -> dict[str, str]:
    return THEMES[name] if name else _current


def current_name() -> str:
    return _current_name


def color(token: str):
    """A QColor for a token of the current theme."""
    from PySide6.QtGui import QColor

    v = _current[token]
    if v.startswith("rgba("):
        r, g, b, a = (int(x) for x in v[5:-1].split(","))
        return QColor(r, g, b, a)
    return QColor(v)


def write_icons(name: str, directory: str | os.PathLike) -> Path:
    """Draw this theme's arrow and tick icons as PNG files (stylesheets need files).

    Drawn with QPainter rather than shipped as SVG, so they need no image plugin
    and take the theme's colours.
    """
    from PySide6.QtCore import QPointF, Qt
    from PySide6.QtGui import QColor, QImage, QPainter, QPainterPath, QPen

    t = THEMES[name]
    d = Path(directory) / name
    d.mkdir(parents=True, exist_ok=True)
    fills = {"up": t["text"], "down": t["text"], "up-disabled": t["disabled"],
             "down-disabled": t["disabled"], "check": t["on_accent"]}
    scale = 4  # 64 px, sharp on HiDPI screens; Qt scales it to the rule's width/height
    for fname, c in fills.items():
        pts = _ICONS[fname.split("-")[0]]
        img = QImage(16 * scale, 16 * scale, QImage.Format_ARGB32_Premultiplied)
        img.fill(Qt.transparent)
        p = QPainter(img)
        p.setRenderHint(QPainter.Antialiasing)
        p.scale(scale, scale)
        p.setPen(QPen(QColor(c), 2.3, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin))
        path = QPainterPath(QPointF(*pts[0]))
        for pt in pts[1:]:
            path.lineTo(QPointF(*pt))
        p.drawPath(path)
        p.end()
        img.save(str(d / f"{fname}.png"))
    return d


def stylesheet(name: str, icon_dir: str | os.PathLike) -> str:
    return STYLE_TEMPLATE.format(icons=Path(icon_dir).as_posix(), **THEMES[name])


def palette(name: str):
    """A QPalette so widgets the stylesheet doesn't cover (dialogs, the colour picker) match."""
    from PySide6.QtGui import QColor, QPalette

    t = THEMES[name]
    p = QPalette()
    roles = {
        QPalette.Window: t["window"],
        QPalette.WindowText: t["text"],
        QPalette.Base: t["input"],
        QPalette.AlternateBase: t["card"],
        QPalette.ToolTipBase: t["tooltip"],
        QPalette.ToolTipText: t["text"],
        QPalette.PlaceholderText: t["muted"],
        QPalette.Text: t["text"],
        QPalette.Button: t["button"],
        QPalette.ButtonText: t["text"],
        QPalette.BrightText: t["error"],
        QPalette.Highlight: t["accent_button"],
        QPalette.HighlightedText: t["on_accent"],
        QPalette.Link: t["accent"],
        QPalette.LinkVisited: t["accent"],
        QPalette.Light: t["border_strong"],
        QPalette.Midlight: t["border"],
        QPalette.Mid: t["border_strong"],
        QPalette.Dark: t["nav"],
        QPalette.Shadow: "#000000",
    }
    for role, c in roles.items():
        p.setColor(role, QColor(c))
    for role in (QPalette.WindowText, QPalette.Text, QPalette.ButtonText):
        p.setColor(QPalette.Disabled, role, QColor(t["disabled"]))
    return p


def _listen_to_portal(callback):
    """Call back when the desktop portal says the colour-scheme changed. Returns the
    listener (keep a reference) or None when there is no session bus."""
    try:
        from PySide6.QtCore import SLOT, QObject, Slot
        from PySide6.QtDBus import QDBusConnection, QDBusVariant
    except ImportError:
        return None

    class _Listener(QObject):
        @Slot(str, str, QDBusVariant)
        def changed(self, namespace, key, _value) -> None:
            if namespace == "org.freedesktop.appearance" and key == "color-scheme":
                callback()

    bus = QDBusConnection.sessionBus()
    if not bus.isConnected():
        return None
    listener = _Listener()
    ok = bus.connect("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                     "org.freedesktop.portal.Settings", "SettingChanged",
                     listener, SLOT("changed(QString,QString,QDBusVariant)"))
    return listener if ok else None


class ThemeManager:
    """Owns the theme choice for the running app and re-styles it when that changes."""

    def __init__(self, app) -> None:
        from PySide6.QtCore import QObject, Signal

        class _Notifier(QObject):
            changed = Signal(str)

        global _manager
        _manager = self
        self.app = app
        self.notifier = _Notifier()
        self.changed = self.notifier.changed
        self.choice = load_choice()
        self._icons = tempfile.mkdtemp(prefix="lconnect-theme-")
        self.name: str | None = None
        self._checked = 0.0
        app.setStyle("Fusion")  # draws everything from the palette, unlike the platform style
        try:
            app.styleHints().colorSchemeChanged.connect(lambda *_: self.refresh())
        except AttributeError:  # Qt < 6.5
            pass
        self._portal = _listen_to_portal(self.refresh)
        self.refresh()

    def set_choice(self, choice: str, persist: bool = True) -> None:
        self.choice = normalise(choice) or "system"
        if persist:
            try:
                save_choice(self.choice)
            except OSError:
                pass
        self.refresh()

    def refresh(self) -> None:
        """Re-check the desktop preference and re-style if the theme changed."""
        self._checked = time.monotonic()
        name = resolve(self.choice, system_scheme() if self.choice == "system" else None)
        if name == self.name:
            return
        self.apply(name)

    def refresh_soon(self) -> None:
        """refresh(), at most every few seconds (called whenever the window is focused)."""
        if self.choice == "system" and time.monotonic() - self._checked > 3:
            self.refresh()

    def apply(self, name: str) -> None:
        global _current, _current_name
        _current, _current_name = THEMES[name], name
        self.name = name
        icons = write_icons(name, self._icons)
        self.app.setPalette(palette(name))
        self.app.setStyleSheet(stylesheet(name, icons))
        for w in self.app.allWidgets():
            w.update()
        self.changed.emit(name)
