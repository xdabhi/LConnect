"""Light/dark theme: choice, desktop detection, stylesheet and the Qt side."""

import json
import os
import re

import pytest

from lconnect.gui import theme


@pytest.fixture
def cfgdir(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    monkeypatch.delenv("LCONNECT_CONFIG", raising=False)
    monkeypatch.delenv("LCONNECT_THEME", raising=False)
    return tmp_path / "lconnect"


def _luminance(hex_color: str) -> float:
    def ch(v: int) -> float:
        c = v / 255
        return c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4

    r, g, b = (int(hex_color[i:i + 2], 16) for i in (1, 3, 5))
    return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)


def _contrast(a: str, b: str) -> float:
    la, lb = sorted((_luminance(a), _luminance(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


def test_both_themes_define_the_same_tokens():
    assert set(theme.DARK) == set(theme.LIGHT)


@pytest.mark.parametrize("name", ["dark", "light"])
def test_text_is_readable(name):
    t = theme.THEMES[name]
    for bg in ("window", "card", "input", "button", "nav"):
        assert _contrast(t["text"], t[bg]) >= 7, bg
        assert _contrast(t["muted"], t[bg]) >= 4.5, bg
    assert _contrast(t["on_accent"], t["accent_button"]) >= 3
    assert _contrast(t["banner_text"], t["banner_bg"]) >= 4.5
    for c in ("warning", "error", "accent"):
        assert _contrast(t[c], t["card"]) >= 3, c


@pytest.mark.parametrize("name", ["dark", "light"])
def test_stylesheet_is_complete(name, tmp_path):
    css = theme.stylesheet(name, tmp_path)
    assert "{" in css and "{{" not in css  # every placeholder filled, braces unescaped
    # every colour in the stylesheet comes from this theme
    used = set(re.findall(r"#[0-9a-fA-F]{6}", css))
    assert used <= {v for v in theme.THEMES[name].values()}
    assert f'url("{tmp_path.as_posix()}/check.png")' in css
    # dialogs and menus are covered, not left to the desktop's palette
    for sel in ("QDialog", "QMenu", "QToolTip", "QCheckBox::indicator"):
        assert sel in css


def test_dark_matches_the_original_look(tmp_path):
    css = theme.stylesheet("dark", tmp_path)
    assert "QMainWindow, QDialog, QWidget#page" in css
    assert "background: #0d1117" in css
    assert "border-left: 3px solid #00d1ff" in css


@pytest.mark.parametrize("raw,want", [
    ("dark", "dark"), ("Light", "light"), (" SYSTEM ", "system"), ("auto", "system"),
    ("", None), (None, None), ("purple", None),
])
def test_normalise(raw, want):
    assert theme.normalise(raw) == want


@pytest.mark.parametrize("choice,system,want", [
    ("dark", "light", "dark"),
    ("light", "dark", "light"),
    ("system", "light", "light"),
    ("system", "dark", "dark"),
    ("system", None, "dark"),   # desktop doesn't say: LConnect's usual dark look
    ("bogus", "light", "light"),  # an unknown choice behaves like "system"
])
def test_resolve(choice, system, want):
    assert theme.resolve(choice, system) == want


@pytest.mark.parametrize("value,want", [(1, "dark"), (2, "light"), (0, None), ("1", "dark"), (None, None), ("x", None)])
def test_portal_value(value, want):
    assert theme.scheme_from_portal_value(value) == want


@pytest.mark.parametrize("scheme,gtk,want", [
    ("'prefer-dark'", None, "dark"),
    ("'prefer-light'", "'Adwaita-dark'", "light"),
    ("'default'", "'Adwaita-dark'", "dark"),
    ("'default'", "'Adwaita'", None),
    (None, None, None),
])
def test_gsettings(scheme, gtk, want):
    assert theme.scheme_from_gtk(scheme, gtk) == want


@pytest.mark.parametrize("value,want", [
    ("Adwaita:dark", "dark"), ("Adwaita:light", "light"), ("catppuccin-mocha-dark", "dark"),
    ("Breeze", None), ("", None), (None, None),
])
def test_gtk_theme_env(value, want):
    assert theme.scheme_from_gtk_theme_env(value) == want


def test_choice_defaults_to_system(cfgdir):
    assert theme.load_choice() == "system"


def test_choice_round_trip(cfgdir):
    theme.save_choice("light")
    assert theme.load_choice() == "light"
    assert json.loads((cfgdir / "gui.json").read_text()) == {"theme": "light"}
    # other keys in gui.json survive
    (cfgdir / "gui.json").write_text(json.dumps({"theme": "light", "other": 1}))
    theme.save_choice("dark")
    assert json.loads((cfgdir / "gui.json").read_text()) == {"theme": "dark", "other": 1}


def test_choice_not_in_daemon_config(cfgdir):
    theme.save_choice("dark")
    assert not (cfgdir / "config.json").exists()


def test_broken_prefs_file(cfgdir):
    cfgdir.mkdir(parents=True)
    (cfgdir / "gui.json").write_text("{not json")
    assert theme.load_choice() == "system"
    theme.save_choice("light")
    assert theme.load_choice() == "light"


def test_env_overrides_saved_choice(cfgdir, monkeypatch):
    theme.save_choice("light")
    monkeypatch.setenv("LCONNECT_THEME", "dark")
    assert theme.load_choice() == "dark"
    assert theme.env_overrides()
    monkeypatch.setenv("LCONNECT_THEME", "nonsense")
    assert theme.load_choice() == "light"
    assert not theme.env_overrides()


# --- Qt side ----------------------------------------------------------------

@pytest.fixture(scope="module")
def qapp():
    pytest.importorskip("PySide6.QtWidgets")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication(["test"])


def test_icons_are_drawn(qapp, tmp_path):
    from PySide6.QtGui import QImage

    d = theme.write_icons("light", tmp_path)
    for name in ("up", "down", "up-disabled", "down-disabled", "check"):
        img = QImage(str(d / f"{name}.png"))
        assert not img.isNull() and img.width() == 64


def test_manager_switches_theme(qapp, cfgdir, monkeypatch):
    from PySide6.QtGui import QPalette

    monkeypatch.setattr(theme, "system_scheme", lambda: None)
    mgr = theme.ThemeManager(qapp)
    seen = []
    mgr.changed.connect(seen.append)
    assert theme.manager() is mgr
    assert mgr.choice == "system" and mgr.name == "dark"
    assert qapp.palette().color(QPalette.Window).name() == theme.DARK["window"]
    assert "#0d1117" in qapp.styleSheet()

    mgr.set_choice("light")
    assert mgr.name == "light" and seen == ["light"]
    assert qapp.palette().color(QPalette.Window).name() == theme.LIGHT["window"]
    assert theme.LIGHT["window"] in qapp.styleSheet()
    assert theme.current_name() == "light"
    assert theme.color("canvas").name() == theme.LIGHT["canvas"]
    assert theme.load_choice() == "light"  # saved

    # following the desktop: a change there is picked up on refresh
    mgr.set_choice("system")
    assert mgr.name == "dark"
    monkeypatch.setattr(theme, "system_scheme", lambda: "light")
    mgr.refresh()
    assert mgr.name == "light"
    seen.clear()
    mgr.refresh()  # unchanged: no re-style
    assert seen == []
    mgr.set_choice("dark")


def test_rgba_token(qapp):
    c = theme.color("box")
    assert c.alpha() < 255
