//! Light and dark themes (gui/theme.py).
//!
//! The choice is "system", "dark" or "light", kept in gui.json next to the
//! daemon's config.json. "system" follows the desktop (winit's report, the XDG
//! desktop portal, GTK settings) and falls back to dark. `LCONNECT_THEME`
//! overrides it for one run.

use egui::{Color32, CornerRadius, Stroke, Visuals};
use serde_json::{json, Value};
use std::time::Duration;

pub const CHOICES: [&str; 3] = ["system", "dark", "light"];

pub fn label(choice: &str) -> &'static str {
    match choice {
        "dark" => "Dark",
        "light" => "Light",
        _ => "Follow the desktop",
    }
}

/// Every colour the GUI draws comes from one of these.
#[derive(Clone, Copy)]
pub struct Tokens {
    pub window: Color32,
    pub nav: Color32,
    pub nav_selected: Color32,
    pub card: Color32,
    pub input: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub swatch_border: Color32,
    pub text: Color32,
    pub text_strong: Color32,
    pub muted: Color32,
    pub disabled: Color32,
    pub accent: Color32,
    pub accent_button: Color32,
    pub accent_button_hover: Color32,
    pub on_accent: Color32,
    pub selection: Color32,
    pub banner_bg: Color32,
    pub banner_border: Color32,
    pub banner_text: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub marker: Color32,
    pub grid: Color32,
    pub canvas: Color32,
    pub handle: Color32,
    pub guide: Color32,
    pub boxline: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DARK: Tokens = Tokens {
    window: hex(0x0d1117),
    nav: hex(0x090c10),
    nav_selected: hex(0x151b24),
    card: hex(0x131922),
    input: hex(0x11151c),
    button: hex(0x1b2430),
    button_hover: hex(0x222d3b),
    border: hex(0x222a35),
    border_strong: hex(0x2d3848),
    swatch_border: hex(0x3a4250),
    text: hex(0xe6e9ef),
    text_strong: hex(0xffffff),
    muted: hex(0x8892a0),
    disabled: hex(0x5a6472),
    accent: hex(0x00d1ff),
    accent_button: hex(0x00a7cc),
    accent_button_hover: hex(0x00d1ff),
    on_accent: hex(0x001018),
    selection: hex(0x1b2430),
    banner_bg: hex(0x3a1d1d),
    banner_border: hex(0x7a3030),
    banner_text: hex(0xffd0d0),
    warning: hex(0xffb86b),
    error: hex(0xff7b7b),
    marker: hex(0xff9f43),
    grid: hex(0x2a313d),
    canvas: hex(0x0b0e13),
    handle: hex(0xffffff),
    guide: hex(0xff4fd8),
    boxline: Color32::from_rgba_premultiplied(70, 70, 70, 70),
};

pub const LIGHT: Tokens = Tokens {
    window: hex(0xf4f6f9),
    nav: hex(0xe8ecf1),
    nav_selected: hex(0xffffff),
    card: hex(0xffffff),
    input: hex(0xffffff),
    button: hex(0xeef1f5),
    button_hover: hex(0xe3e8ee),
    border: hex(0xdde2e8),
    border_strong: hex(0xc5ccd6),
    swatch_border: hex(0x9aa3b0),
    text: hex(0x1d232c),
    text_strong: hex(0x0b0f14),
    muted: hex(0x5d6775),
    disabled: hex(0xa3abb6),
    accent: hex(0x0087a8),
    accent_button: hex(0x0096bd),
    accent_button_hover: hex(0x00a9d4),
    on_accent: hex(0xffffff),
    selection: hex(0xdcf3f9),
    banner_bg: hex(0xfdecec),
    banner_border: hex(0xe5a3a3),
    banner_text: hex(0x8a1f1f),
    warning: hex(0xb25e00),
    error: hex(0xc62828),
    marker: hex(0xe07000),
    grid: hex(0xe1e5ea),
    canvas: hex(0x1a1f27), // stays dark: LCD and LED previews read as hardware
    handle: hex(0xffffff),
    guide: hex(0xd6249f),
    boxline: Color32::from_rgba_premultiplied(90, 90, 90, 90),
};

pub fn tokens(name: &str) -> Tokens {
    if name == "light" {
        LIGHT
    } else {
        DARK
    }
}

// --- preference -------------------------------------------------------------

pub fn prefs_path() -> std::path::PathBuf {
    crate::config::config_dir().join("gui.json")
}

pub fn normalise(choice: &str) -> Option<&'static str> {
    let c = choice.trim().to_lowercase();
    let c = if matches!(c.as_str(), "auto" | "follow" | "desktop") { "system".to_string() } else { c };
    CHOICES.iter().find(|x| **x == c).copied()
}

pub fn env_overrides() -> bool {
    std::env::var("LCONNECT_THEME").ok().and_then(|v| normalise(&v)).is_some()
}

/// $LCONNECT_THEME, then gui.json, then "system".
pub fn load_choice() -> &'static str {
    if let Some(c) = std::env::var("LCONNECT_THEME").ok().and_then(|v| normalise(&v)) {
        return c;
    }
    std::fs::read_to_string(prefs_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("theme").and_then(|t| t.as_str()).and_then(normalise))
        .unwrap_or("system")
}

pub fn save_choice(choice: &str) {
    save_pref("theme", json!(normalise(choice).unwrap_or("system")));
}

/// One value from gui.json.
pub fn load_pref(key: &str) -> Option<Value> {
    std::fs::read_to_string(prefs_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get(key).cloned())
}

/// Write one value into gui.json, keeping the others.
pub fn save_pref(key: &str, value: Value) {
    let path = prefs_path();
    let mut data = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}));
    data[key] = value;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string_pretty(&data).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

// --- what the desktop prefers -------------------------------------------------

/// org.freedesktop.appearance color-scheme: 1 = prefer dark, 2 = prefer light.
pub fn scheme_from_portal_output(out: &str) -> Option<&'static str> {
    // gdbus prints e.g. "(<<uint32 1>>,)"
    let digits: String = out.rsplit("uint32").next()?.chars().filter(|c| c.is_ascii_digit()).collect();
    match digits.parse::<u32>().ok()? {
        1 => Some("dark"),
        2 => Some("light"),
        _ => None,
    }
}

pub fn scheme_from_gtk(color_scheme: &str, gtk_theme: &str) -> Option<&'static str> {
    let cs = color_scheme.trim().trim_matches(|c| c == '\'' || c == '"').to_lowercase();
    match cs.as_str() {
        "prefer-dark" => return Some("dark"),
        "prefer-light" => return Some("light"),
        _ => {}
    }
    let t = gtk_theme.trim().trim_matches(|c| c == '\'' || c == '"').to_lowercase();
    (!t.is_empty() && t.contains("dark")).then_some("dark")
}

pub fn scheme_from_gtk_theme_env(v: &str) -> Option<&'static str> {
    let v = v.trim().to_lowercase();
    if v.is_empty() {
        None
    } else if v.ends_with(":dark") {
        Some("dark")
    } else if v.ends_with(":light") {
        Some("light")
    } else {
        v.contains("dark").then_some("dark")
    }
}

fn run(bin: &str, args: &[&str]) -> Option<String> {
    let path = crate::sensors::which(bin)?;
    crate::sensors::run_with_timeout(&path, args, Duration::from_millis(800))
}

fn portal_scheme() -> Option<&'static str> {
    let out = run(
        "gdbus",
        &[
            "call", "--session", "--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop",
            "--method", "org.freedesktop.portal.Settings.ReadOne", "org.freedesktop.appearance", "color-scheme",
        ],
    )?;
    scheme_from_portal_output(&out)
}

fn gtk_scheme() -> Option<&'static str> {
    if let Some(s) = std::env::var("GTK_THEME").ok().and_then(|v| scheme_from_gtk_theme_env(&v)) {
        return Some(s);
    }
    let get = |k: &str| run("gsettings", &["get", "org.gnome.desktop.interface", k]).unwrap_or_default();
    scheme_from_gtk(&get("color-scheme"), &get("gtk-theme"))
}

/// "dark", "light", or None when the desktop doesn't say. `winit` is what the
/// window system reported, if anything.
pub fn system_scheme(winit: Option<egui::Theme>) -> Option<&'static str> {
    if let Some(t) = winit {
        return Some(if t == egui::Theme::Dark { "dark" } else { "light" });
    }
    portal_scheme().or_else(gtk_scheme)
}

pub fn resolve(choice: &str, system: Option<&str>) -> &'static str {
    match normalise(choice).unwrap_or("system") {
        "system" => {
            if system == Some("light") {
                "light"
            } else {
                "dark"
            }
        }
        "light" => "light",
        _ => "dark",
    }
}

// --- applying it ---------------------------------------------------------------

pub fn apply(ctx: &egui::Context, name: &str) {
    let t = tokens(name);
    // Pin egui to this theme, or it swaps in its own style when the desktop flips.
    ctx.set_theme(if name == "light" { egui::Theme::Light } else { egui::Theme::Dark });
    let mut v = if name == "light" { Visuals::light() } else { Visuals::dark() };
    v.override_text_color = Some(t.text);
    v.panel_fill = t.window;
    v.window_fill = t.card;
    v.extreme_bg_color = t.input;
    v.faint_bg_color = t.card;
    v.code_bg_color = t.input;
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.warning;
    v.error_fg_color = t.error;
    v.selection.bg_fill = t.accent_button;
    v.selection.stroke = Stroke::new(1.0_f32, t.on_accent);
    v.window_stroke = Stroke::new(1.0_f32, t.border_strong);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    let r = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.card;
    w.noninteractive.weak_bg_fill = t.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = t.border;
    w.inactive.weak_bg_fill = t.button;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, t.border_strong);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, t.text);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = t.handle;
    w.hovered.weak_bg_fill = t.button_hover;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, t.accent);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, t.text_strong);
    w.hovered.corner_radius = r;
    w.active.bg_fill = t.handle;
    w.active.weak_bg_fill = t.button_hover;
    w.active.bg_stroke = Stroke::new(1.0_f32, t.accent);
    w.active.fg_stroke = Stroke::new(2.0_f32, t.text_strong);
    w.active.corner_radius = r;
    w.open.weak_bg_fill = t.input;
    w.open.bg_stroke = Stroke::new(1.0_f32, t.accent);
    w.open.corner_radius = r;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.slider_width = 220.0;
    });
}

/// Keeps the current choice and what it resolved to.
pub struct ThemeState {
    pub choice: &'static str,
    pub name: &'static str,
    pub system: Option<&'static str>,
    last_probe: Option<std::time::Instant>,
}

impl ThemeState {
    pub fn new() -> Self {
        ThemeState { choice: load_choice(), name: "", system: None, last_probe: None }
    }

    /// Re-resolve (probing the desktop at most every few seconds) and restyle if it changed.
    pub fn update(&mut self, ctx: &egui::Context, force_probe: bool) {
        if self.choice == "system" {
            let due = self.last_probe.map(|t| t.elapsed() > Duration::from_secs(5)).unwrap_or(true);
            if due || force_probe {
                let winit = ctx.input(|i| i.raw.system_theme);
                self.system = system_scheme(winit);
                self.last_probe = Some(std::time::Instant::now());
            }
        }
        let name = resolve(self.choice, self.system);
        if name != self.name {
            self.name = name;
            apply(ctx, name);
        }
    }

    pub fn set_choice(&mut self, ctx: &egui::Context, choice: &str) {
        self.choice = normalise(choice).unwrap_or("system");
        save_choice(self.choice);
        self.update(ctx, true);
    }

    pub fn tokens(&self) -> Tokens {
        tokens(self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes() {
        assert_eq!(normalise(" Auto "), Some("system"));
        assert_eq!(normalise("blue"), None);
        assert_eq!(scheme_from_portal_output("(<<uint32 1>>,)"), Some("dark"));
        assert_eq!(scheme_from_portal_output("(<<uint32 2>>,)"), Some("light"));
        assert_eq!(scheme_from_portal_output("(<<uint32 0>>,)"), None);
        assert_eq!(scheme_from_gtk("'prefer-light'", "'Adwaita-dark'"), Some("light"));
        assert_eq!(scheme_from_gtk("'default'", "'Adwaita-dark'"), Some("dark"));
        assert_eq!(scheme_from_gtk("'default'", "'Adwaita'"), None);
        assert_eq!(scheme_from_gtk_theme_env("Adwaita:light"), Some("light"));
        assert_eq!(resolve("system", None), "dark");
        assert_eq!(resolve("system", Some("light")), "light");
        assert_eq!(resolve("light", Some("dark")), "light");
    }
}
