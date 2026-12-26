//! Overview, Cooling, Lighting, RAM cooler and Settings pages.

use super::theme::{self, Tokens};
use super::widgets::{self as w, CurveEditor, LedPreview, Mc3Preview};
use super::Shared;
use crate::config::{self, Get};
use crate::devices::thermalright as tr;
use crate::effects;
use crate::fan_groups as fg;
use crate::openrgb::selector_matches;
use crate::sensors::metric_info;
use egui::{RichText, Ui};
use serde_json::{json, Value};

fn json_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "?".into(),
        other => other.to_string(),
    }
}

/// A selectable list (the Qt QListWidget column on several pages).
pub(crate) fn target_list(ui: &mut Ui, t: &Tokens, id: &str, labels: &[String], current: &mut usize, width: f32) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(t.card)
        .stroke(egui::Stroke::new(1.0_f32, t.border))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.push_id(id, |ui| ui.vertical(|ui| {
                for (i, l) in labels.iter().enumerate() {
                    let r = w::list_row(ui, t, *current == i, l, width, 30.0);
                    if r.clicked() && *current != i {
                        *current = i;
                        changed = true;
                    }
                }
            }));
        });
    changed
}

// ---------------------------------------------------------------------------
pub fn overview(ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
    let v = &sh.values;
    let tiles = ["cpu_temp", "gpu_temp", "coolant_temp", "pump_rpm", "cpu_load", "gpu_load", "ram_used", "cpu_freq"];
    let gap = 12.0;
    let width = ((ui.available_width() - 3.0 * gap) / 4.0).max(120.0);
    for row in tiles.chunks(4) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for m in row {
                let (label, unit) = metric_info(m).unwrap_or((m, ""));
                w::stat_tile(ui, t, label, v.get(*m).and_then(|x| x.as_f64()), unit, width);
            }
        });
        ui.add_space(gap);
    }
    w::card(ui, t, |ui| {
        w::card_title(ui, t, "Devices");
        ui.add_space(6.0);
        if sh.status.is_null() {
            w::muted(ui, t, "Waiting for the daemon…");
            return;
        }
        let st = &sh.status;
        let wl = st.get("wireless").cloned().unwrap_or(Value::Null);
        let devices = sh.devices();
        let mut any = false;
        if wl.b("present") {
            w::muted(ui, t, format!("Wireless dongle: master {}, channel {}", json_str(&wl["master"]), json_str(&wl["channel"])));
            any = true;
        }
        for d in &devices {
            any = true;
            let mut bits: Vec<(String, Option<egui::Color32>)> = vec![];
            if d.b("rpm_sync") {
                bits.push(("fans follow the motherboard (MB RPM Sync on)".into(), Some(t.warning)));
            } else if let Some(a) = d.get("fan_rpm").and_then(|f| f.as_array()).filter(|a| !a.is_empty()) {
                bits.push((format!("fans {} RPM", a.iter().map(json_str).collect::<Vec<_>>().join(" / ")), None));
            }
            if d.b("pump_rpm") {
                bits.push((format!("pump {} RPM", json_str(&d["pump_rpm"])), None));
            }
            if d.b("coolant_temp") {
                bits.push((format!("liquid {} °C", json_str(&d["coolant_temp"])), None));
            }
            let ty = d.s_or("type", "");
            if ty == "lcd" {
                let fw = d.s("firmware").filter(|s| !s.is_empty()).unwrap_or("?");
                bits.push((format!("{}×{} · {} fps · fw {fw}", json_str(&d["width"]), json_str(&d["height"]), d.f_or("fps", 0.0)), None));
            }
            if ty == "openrgb" {
                bits.push((format!("{} LEDs via OpenRGB", json_str(&d["leds"])), None));
                if !d.b("controlled") {
                    bits.push(("not controlled (pick it in Settings)".into(), None));
                }
            }
            if ty == "thermalright" {
                bits.push((format!("RAM cooler · model byte {} ({})", json_str(&d["pm"]), json_str(&d["identified"])), None));
            }
            let kind = match ty {
                "wireless" => "Wireless",
                "lcd" => "LCD",
                "ledring" => "ARGB",
                "openrgb" => "OpenRGB",
                "thermalright" => "Thermalright",
                o => o,
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(RichText::new(d.s_or("display", "?")).strong().color(t.text_strong));
                ui.label(RichText::new(format!(" · {kind}")).color(t.muted));
                for (b, c) in bits {
                    ui.label(RichText::new(" · ").color(t.muted));
                    ui.label(RichText::new(b).color(c.unwrap_or(t.muted)));
                }
            });
        }
        if wl.b("present") {
            for u in wl.get("unbound").and_then(|u| u.as_array()).cloned().unwrap_or_default() {
                w::colored(
                    ui,
                    t.warning,
                    format!(
                        "{} {} is bound to another dongle ({}). Pair it once in L-Connect 3 to control it here.",
                        u.s_or("name", "?"),
                        json_str(&u["id"]),
                        json_str(&u["master"])
                    ),
                );
            }
        }
        let o = st.get("openrgb").cloned().unwrap_or(Value::Null);
        if !o.b("connected") && o.b("error") {
            w::muted(ui, t, o.s_or("error", ""));
        }
        if let Some(errs) = st.get("errors").and_then(|e| e.as_object()) {
            for e in errs.values() {
                any = true;
                w::colored(ui, t.error, format!("⚠ {}", json_str(e)));
            }
        }
        if !any {
            let hint = if cfg!(windows) {
                "No Lian Li devices found. Check the USB cables, and that L-Connect 3 is fully closed (see WINDOWS.md)."
            } else {
                "No Lian Li devices found. Check the USB cables and udev rules (see README)."
            };
            w::muted(ui, t, hint);
        }
    });
}

// ---------------------------------------------------------------------------
/// The daemon's reason a reading is missing ("CPU temperature: ..."), without the label.
fn sensor_problem(sh: &Shared, what: &str) -> Option<String> {
    sh.status.get("sensor_problems")?.as_array()?.iter().filter_map(|p| p.as_str()).find_map(|p| {
        p.strip_prefix(what).map(|r| {
            let r = r.trim_start_matches(':').trim();
            let mut r = r.to_string();
            if !r.ends_with('.') {
                r.push('.');
            }
            r
        })
    })
}

const MB_NOTE_OFF: &str = "MB RPM Sync isn't supported in LConnect yet, so LConnect always sets the speed.";

#[derive(Default)]
pub struct Cooling {
    selected: Option<(String, &'static str)>,
    loaded: Option<((String, &'static str), u64)>,
    mode: String,
    sensor: String,
    /// The chosen preset, or None when the editor holds the group's own points.
    preset: Option<String>,
    editor: CurveEditor,
    fixed: i64,
    save_name: Option<String>,
}

impl Cooling {
    fn load(&mut self, cfg: &Value, g: &fg::Group, spec: &Value) {
        let m = spec.s_or("mode", "curve");
        self.mode = if ["curve", "fixed", "hardware"].contains(&m) { m.to_string() } else { "curve".into() };
        self.sensor = fg::effective_sensor(cfg, spec);
        let curve = spec.s_or("curve", "").to_string();
        self.preset = if fg::is_custom(&curve) { None } else { Some(curve.clone()) };
        self.editor.rpm_range = g.pump_rpm_range;
        self.editor.set_points(fg::curve_points(cfg, &curve));
        self.fixed = spec.f_or("percent", 50.0) as i64;
    }

    fn rpm_suffix(&self, g: Option<&fg::Group>, pct: f64) -> String {
        match g.and_then(|g| g.pump_rpm_range) {
            Some(r) => format!("≈ {} RPM", fg::pct_to_rpm(pct, r)),
            None => String::new(),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
        let groups = if sh.status.is_null() { vec![] } else { fg::groups(&sh.status) };
        let keys: Vec<(String, &'static str)> = groups.iter().map(|g| (g.dev_id.clone(), g.part)).collect();
        if self.selected.as_ref().map(|k| !keys.contains(k)).unwrap_or(true) {
            self.selected = keys.first().cloned();
        }
        let cur = self.selected.as_ref().and_then(|k| groups.iter().find(|g| (&g.dev_id, g.part) == (&k.0, k.1)));
        // (re)load the editor when the row or the config changes
        if let Some(g) = cur {
            let key = ((g.dev_id.clone(), g.part), sh.config_gen);
            if self.loaded.as_ref() != Some(&key) {
                let spec = fg::spec_for(&sh.cfg, &g.dev_id, g.part);
                self.load(&sh.cfg, g, &spec);
                self.loaded = Some(key);
            }
        } else {
            self.editor.rpm_range = None;
        }

        // --- fan groups ------------------------------------------------------
        let synced: Vec<String> =
            sh.devices().iter().filter(|d| d.b("rpm_sync")).map(|d| d.s("display").or(d.s("name")).unwrap_or("?").to_string()).collect();
        w::card(ui, t, |ui| {
            ui.horizontal(|ui| {
                w::card_title(ui, t, "Fan groups");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut on = !synced.is_empty();
                    w::toggle(ui, t, &mut on, false)
                        .on_hover_text("Letting the motherboard's fan header set the speed isn't supported in LConnect yet, so LConnect always sets the speed itself.");
                    ui.label(RichText::new("MB RPM Sync").color(t.disabled));
                });
            });
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                if synced.is_empty() {
                    w::muted(ui, t, MB_NOTE_OFF);
                } else {
                    w::colored(ui, t.warning, format!(
                        "MB RPM Sync is on for {}: those fans follow the motherboard and ignore the speed set here. LConnect can't switch it off yet, so turn it off once in L-Connect 3.",
                        synced.join(", ")
                    ));
                }
            });
            if cfg!(windows) && sh.values.get("cpu_temp").and_then(|v| v.as_f64()).is_none() {
                let why = sensor_problem(sh, "CPU temperature").unwrap_or_else(|| "Windows gives no CPU temperature without the PawnIO driver.".into());
                w::colored(
                    ui,
                    t.warning,
                    format!("No CPU temperature: {why} Groups that follow CPU run at full speed for safety until it reads, or pick Coolant or GPU for them."),
                );
            }
            ui.add_space(6.0);
            if groups.is_empty() {
                w::muted(ui, t, "No fan groups found. Wireless fans, wireless AIOs and HydroShift II pumps show up here.");
                return;
            }
            egui_extras_table(ui, t, &groups, &sh.cfg, &sh.values, &mut self.selected);
        });
        ui.add_space(14.0);

        // --- speed profile -----------------------------------------------------
        let cur = self.selected.as_ref().and_then(|k| groups.iter().find(|g| (&g.dev_id, g.part) == (&k.0, k.1))).cloned();
        let has = cur.is_some();
        w::card(ui, t, |ui| {
            ui.add_enabled_ui(has, |ui| self.profile(ui, sh, t, cur.as_ref()));
        });

        if let Some(name) = self.save_name.as_mut() {
            let mut close = false;
            let mut save = false;
            egui::Window::new("Save as preset").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    let r = ui.text_edit_singleline(name);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                    r.request_focus();
                });
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    if ui.button("Save").clicked() {
                        save = true;
                    }
                });
            });
            if save {
                let name = name.trim().to_string();
                if fg::is_custom(&name) {
                    sh.tell("LConnect", "Pick a name that doesn't start with \"custom:\".");
                } else if !name.is_empty() {
                    config::child(&mut sh.cfg, "curves")[&name] = json!({"sensor": self.sensor, "points": self.editor.points});
                    self.preset = Some(name);
                    sh.push_config();
                }
                close = true;
            }
            if close {
                self.save_name = None;
            }
        }
    }

    fn profile(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens, g: Option<&fg::Group>) {
        let title = match g {
            Some(g) => format!("Speed profile · {}", g.name),
            None => "Speed profile".into(),
        };
        w::card_title(ui, t, &title);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (k, l) in [("curve", "Curve"), ("fixed", "Fixed speed"), ("hardware", "Hardware default")] {
                ui.radio_value(&mut self.mode, k.to_string(), l);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut choices: Vec<String> = fg::BASE_SENSORS.iter().map(|s| s.to_string()).collect();
                choices.extend(sh.sources.iter().filter(|s| s.starts_with("hwmon:")).cloned());
                if !choices.contains(&self.sensor) {
                    choices.push(self.sensor.clone());
                }
                let items: Vec<(String, String)> =
                    choices.iter().map(|k| (k.clone(), if fg::has_label(k) { fg::sensor_label(k) } else { k.clone() })).collect();
                ui.add_enabled_ui(self.mode == "curve", |ui| {
                    w::combo(ui, "cool_sensor", &mut self.sensor, &items, 150.0);
                });
                ui.label("Temperature");
            });
        });
        let pct_label = |me: &Self, pct: f64| me.rpm_suffix(g, pct);
        match self.mode.as_str() {
            "curve" => {
                ui.horizontal(|ui| {
                    ui.label("Preset");
                    let mut names: Vec<(String, String)> = vec![];
                    if self.preset.is_none() {
                        names.push(("\u{0}custom".into(), "Custom".into()));
                    }
                    names.extend(fg::presets(&sh.cfg).into_iter().map(|n| (n.clone(), n)));
                    let mut pick = self.preset.clone().unwrap_or_else(|| "\u{0}custom".into());
                    if w::combo(ui, "cool_preset", &mut pick, &names, 140.0) && pick != "\u{0}custom" {
                        self.editor.set_points(fg::curve_points(&sh.cfg, &pick));
                        // a preset brings its own temperature source
                        if let Some(s) = sh.cfg.get("curves").and_then(|c| c.get(&pick)).and_then(|c| c.s("sensor")) {
                            self.sensor = s.to_string();
                        }
                        self.preset = Some(pick);
                    }
                    if w::button(ui, "Save as preset…").clicked() {
                        self.save_name = Some(String::new());
                    }
                    let deletable = self.preset.as_ref().map(|p| config::default_curves().get(p).is_none()).unwrap_or(false);
                    if ui.add_enabled(deletable, egui::Button::new("Delete preset")).clicked() {
                        let name = self.preset.clone().unwrap();
                        let users = sh
                            .cfg
                            .get("cooling")
                            .and_then(|c| c.as_object())
                            .map(|c| {
                                c.values().filter(|v| v.s("curve") == Some(&name) || v.get("pump").and_then(|p| p.s("curve")) == Some(&name)).count()
                            })
                            .unwrap_or(0);
                        if users > 0 {
                            sh.tell("LConnect", format!("“{name}” is still used by {users} group(s). Pick another preset for them first."));
                        } else {
                            if let Some(c) = sh.cfg.get_mut("curves").and_then(|c| c.as_object_mut()) {
                                c.remove(&name);
                            }
                            sh.push_config();
                            self.preset = None;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let sel = self.editor.selected;
                        let on = sel >= 0 && (sel as usize) < self.editor.points.len();
                        if on {
                            let [pt, pd] = self.editor.points[sel as usize];
                            ui.label(RichText::new(pct_label(self, pd)).color(t.muted));
                            let (mut tt, mut dd) = (pt as i64, pd as i64);
                            let r2 = ui.add(egui::DragValue::new(&mut dd).range(0..=100).suffix(" %"));
                            let r1 = ui.add(egui::DragValue::new(&mut tt).range(w::T_MIN as i64..=w::T_MAX as i64).suffix(" °C"));
                            if r1.changed() || r2.changed() {
                                self.editor.set_point(sel as usize, tt as f64, dd as f64);
                                self.preset = None;
                            }
                        } else {
                            ui.add_enabled(false, egui::DragValue::new(&mut 0).suffix(" %"));
                            ui.add_enabled(false, egui::DragValue::new(&mut 0).suffix(" °C"));
                        }
                        ui.label("Point");
                    });
                });
            }
            "fixed" => {
                ui.horizontal(|ui| {
                    ui.label("Speed");
                    let extra = pct_label(self, self.fixed as f64);
                    ui.add(egui::Slider::new(&mut self.fixed, 0..=100).show_value(false));
                    ui.label(format!("{}%{}", self.fixed, if extra.is_empty() { String::new() } else { format!("  ({extra})") }));
                });
            }
            _ => {
                w::muted(ui, t, "LConnect leaves this group alone: the fan controller or the motherboard sets its speed.");
            }
        }
        ui.add_space(6.0);
        self.editor.current = sh.values.get(&self.sensor).and_then(|v| v.as_f64());
        self.editor.set_fixed(if self.mode == "fixed" { Some(self.fixed as f64) } else { None });
        let enabled = g.is_some() && self.mode != "hardware";
        let ev = self.editor.show(ui, t, enabled, 300.0);
        if ev.changed {
            self.preset = None;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if self.mode == "curve" {
                w::muted(ui, t, "Click a point to select it · drag to move · double-click to add · right-click to remove");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if w::primary_button(ui, t, "Apply").clicked() {
                    if let Some(g) = g {
                        fg::apply_row(&mut sh.cfg, &g.dev_id, g.part, &self.mode, &self.sensor, self.fixed, self.preset.as_deref(), &self.editor.points);
                        sh.push_config();
                    }
                }
                if w::button(ui, "Default").on_hover_text("Put this group back to LConnect's default settings (not applied until you press Apply)").clicked() {
                    if let Some(g) = g {
                        let spec = fg::default_spec(g.part);
                        let cfg = sh.cfg.clone();
                        self.load(&cfg, g, &spec);
                    }
                }
            });
        });
    }
}

/// The fan groups table: # · Group · Control · Temperature · Speed · Fans.
fn egui_extras_table(ui: &mut Ui, t: &Tokens, groups: &[fg::Group], cfg: &Value, values: &Value, selected: &mut Option<(String, &'static str)>) {
    let cols = ["#", "Group", "Control", "Temperature", "Speed", "Fans"];
    let rows: Vec<[String; 6]> = groups
        .iter()
        .enumerate()
        .map(|(r, g)| {
            let spec = fg::spec_for(cfg, &g.dev_id, g.part);
            [
                (r + 1).to_string(),
                g.name.clone(),
                fg::control_text(&spec),
                fg::temp_text(cfg, &spec, values),
                fg::speed_text(g, &spec),
                if g.part == "pump" { "Pump".into() } else { g.count.map(|c| c.to_string()).unwrap_or_default() },
            ]
        })
        .collect();
    // column widths: fit the text, Group takes the rest
    let font = egui::FontId::proportional(14.0);
    let measure = |s: &str| ui.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), t.text).size().x);
    let mut widths: Vec<f32> = (0..6).map(|c| rows.iter().map(|r| measure(&r[c])).chain([measure(cols[c])]).fold(0.0, f32::max) + 24.0).collect();
    let total = ui.available_width();
    let others: f32 = widths.iter().enumerate().filter(|(i, _)| *i != 1).map(|(_, w)| w).sum();
    widths[1] = (total - others).max(widths[1]);
    let row_h = 36.0;
    let paint_row = |ui: &mut Ui, cells: &[String], header: bool, fill: Option<egui::Color32>| -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(total, row_h), if header { egui::Sense::hover() } else { egui::Sense::click() });
        let p = ui.painter();
        if let Some(f) = fill {
            p.rect_filled(rect, egui::CornerRadius::same(6), f);
        } else if resp.hovered() && !header {
            p.rect_filled(rect, egui::CornerRadius::same(6), t.button_hover);
        }
        let mut x = rect.left();
        for (c, text) in cells.iter().enumerate() {
            let color = if header { t.muted } else { t.text };
            let f = if header { egui::FontId::proportional(12.0) } else { font.clone() };
            p.text(egui::pos2(x + 10.0, rect.center().y), egui::Align2::LEFT_CENTER, text, f, color);
            x += widths[c];
        }
        if !header {
            p.line_segment([rect.left_bottom(), rect.right_bottom()], egui::Stroke::new(1.0_f32, t.border));
        }
        resp
    };
    paint_row(ui, &cols.map(String::from), true, None);
    for (r, cells) in rows.iter().enumerate() {
        let key = (groups[r].dev_id.clone(), groups[r].part);
        let sel = selected.as_ref() == Some(&key);
        if paint_row(ui, cells, false, sel.then_some(t.selection)).clicked() {
            *selected = Some(key);
        }
    }
}

// ---------------------------------------------------------------------------
#[derive(Default)]
pub struct Lighting {
    row: usize,
    loaded: Option<(String, u64)>,
    follow: bool,
    effect: String,
    colors: Vec<String>,
    speed: i64,
    brightness: i64,
    direction: String,
    preview: LedPreview,
    /// "" = the whole fan, else "hub", "ring" or "pump" (CL fans and HydroShift II).
    part: String,
    /// The whole-fan effect while a part is being edited.
    whole: Value,
    /// Parts with their own effect.
    regions: serde_json::Map<String, Value>,
    /// LED count typed for the OpenRGB zone being edited (resizable zones only).
    zone_leds: i64,
    zone_leds_for: Option<(String, String, u64)>,
    /// Strips on the header being edited (an ARGB cable sleeve); 0 = LED by LED.
    zone_rows: i64,
    sync: SyncEditor,
}

/// Device order: L-Connect 3's Sync lighting, one effect through several devices.
#[derive(Default)]
struct SyncEditor {
    loaded: Option<u64>,
    enabled: bool,
    kind: String,
    order: Vec<String>,
    skip: Vec<String>,
    reverse: Vec<String>,
    /// Each device's own brightness in percent, on top of the effect's.
    dim: serde_json::Map<String, Value>,
    effect: String,
    colors: Vec<String>,
    speed: i64,
    brightness: i64,
    direction: String,
}

impl SyncEditor {
    fn load(&mut self, cfg: &Value, devices: &[(String, String)]) {
        let s = cfg.get("sync").cloned().unwrap_or(Value::Null);
        let ids = |k: &str| -> Vec<String> { s.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default() };
        self.enabled = config::truthy(s.get("enabled"));
        self.kind = s.s_or("kind", "continuous").to_string();
        self.order = ids("order");
        self.skip = ids("skip");
        self.reverse = ids("reverse");
        self.dim = s.get("dim").and_then(|d| d.as_object()).cloned().unwrap_or_default();
        self.effect = s.s_or("effect", "lc_meteor").to_string();
        self.colors = s.get("colors").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default();
        if self.colors.is_empty() {
            self.colors = vec!["#8a5cff".into(), "#ff2030".into()];
        }
        self.speed = s.f_or("speed", 50.0) as i64;
        self.brightness = s.f_or("brightness", 100.0) as i64;
        self.direction = s.s_or("direction", "cw").to_string();
        self.fit(devices);
    }

    /// Keep the saved order, drop devices that are gone and add new ones at the end.
    fn fit(&mut self, devices: &[(String, String)]) {
        self.order.retain(|id| devices.iter().any(|d| &d.0 == id));
        for (id, _) in devices {
            if !self.order.contains(id) {
                self.order.push(id.clone());
            }
        }
    }

    fn spec(&self) -> Value {
        json!({
            "enabled": self.enabled, "kind": self.kind, "order": self.order, "skip": self.skip, "reverse": self.reverse, "dim": self.dim,
            "effect": self.effect, "colors": self.colors, "speed": self.speed, "brightness": self.brightness, "direction": self.direction,
        })
    }

    fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens, devices: &[(String, String)]) {
        if self.loaded != Some(sh.config_gen) {
            self.load(&sh.cfg, devices);
            self.loaded = Some(sh.config_gen);
        }
        self.fit(devices);
        w::card(ui, t, |ui| {
            w::card_title(ui, t, "Device order");
            ui.add_space(6.0);
            w::form_row(ui, t, "", |ui| {
                ui.checkbox(&mut self.enabled, "Run one effect through these devices");
            });
            w::form_row(ui, t, "Mode", |ui| {
                w::combo(ui, "sync_kind", &mut self.kind, &w::pairs(&[("continuous", "Flow from device to device"), ("matched", "Same on every device")]), 240.0);
            });
            w::form_row(ui, t, "Order", |ui| {
                ui.vertical(|ui| {
                    if devices.is_empty() {
                        ui.label(egui::RichText::new("No lighting devices found.").small().color(t.muted));
                    }
                    let mut swap: Option<(usize, usize)> = None;
                    let n = self.order.len();
                    for (i, id) in self.order.clone().iter().enumerate() {
                        let name = devices.iter().find(|d| &d.0 == id).map(|d| d.1.clone()).unwrap_or_else(|| id.clone());
                        ui.horizontal(|ui| {
                            let mut on = !self.skip.contains(id);
                            if ui.checkbox(&mut on, format!("{}. {name}", i + 1)).changed() {
                                self.skip.retain(|x| x != id);
                                if !on {
                                    self.skip.push(id.clone());
                                }
                            }
                            if ui.add_enabled(i > 0, egui::Button::new("↑")).on_hover_text("Earlier in the order").clicked() {
                                swap = Some((i, i - 1));
                            }
                            if ui.add_enabled(i + 1 < n, egui::Button::new("↓")).on_hover_text("Later in the order").clicked() {
                                swap = Some((i, i + 1));
                            }
                            let dev = sh.devices().into_iter().find(|d| d.s("id") == Some(id.as_str()));
                            if let Some(d) = dev.filter(|d| d.get("light_confirmed") == Some(&json!(false))) {
                                let tries = d.get("light_tries").and_then(|v| v.as_u64()).unwrap_or(0);
                                ui.label(egui::RichText::new(format!("not taken yet (try {tries})")).small().color(t.muted))
                                    .on_hover_text("LConnect keeps sending the effect until this group shows it");
                            }
                            let mut rev = self.reverse.contains(id);
                            if ui.checkbox(&mut rev, "Reverse").on_hover_text("Run the effect through this device the other way").changed() {
                                self.reverse.retain(|x| x != id);
                                if rev {
                                    self.reverse.push(id.clone());
                                }
                            }
                            let mut pct = self.dim.get(id).and_then(|v| v.as_f64()).unwrap_or(100.0) as i64;
                            if ui.add(egui::DragValue::new(&mut pct).range(0..=100).suffix("%")).on_hover_text("This device's brightness, on top of the effect's (drag or type)").changed() {
                                if pct >= 100 {
                                    self.dim.remove(id);
                                } else {
                                    self.dim.insert(id.clone(), json!(pct));
                                }
                            }
                        });
                    }
                    if let Some((a, b)) = swap {
                        self.order.swap(a, b);
                    }
                });
            });
            let matched = self.kind == "matched";
            let modes: Vec<(String, String)> = crate::lcfx::SYNC_MODES
                .iter()
                .filter(|m| !matched || matches!(m.0, "lc_rainbow" | "lc_rainbow_morph" | "lc_static" | "lc_breathing" | "lc_runway" | "lc_meteor" | "lc_twinkle"))
                .map(|m| (m.0.to_string(), m.1.to_string()))
                .collect();
            if !modes.iter().any(|m| m.0 == self.effect) {
                self.effect = modes[0].0.clone();
            }
            w::form_row(ui, t, "Effect", |ui| {
                w::combo(ui, "sync_effect", &mut self.effect, &modes, 220.0);
            });
            w::form_row(ui, t, "Colours", |ui| {
                for c in self.colors.iter_mut() {
                    w::color_button(ui, c);
                }
                if ui.add_enabled(self.colors.len() < 6, egui::Button::new("+").min_size(egui::vec2(32.0, 26.0))).clicked() {
                    self.colors.push("#ffffff".into());
                }
                if ui.add_enabled(self.colors.len() > 1, egui::Button::new("−").min_size(egui::vec2(32.0, 26.0))).clicked() {
                    self.colors.pop();
                }
            });
            w::form_row(ui, t, "Speed", |ui| {
                let mut lvl = (((self.speed.clamp(1, 100) - 1) as f64 / 99.0) * 4.0).round() as i64;
                if ui.add(egui::Slider::new(&mut lvl, 0..=4).custom_formatter(|v, _| format!("{}", v as i64 + 1))).changed() {
                    self.speed = [1, 25, 50, 75, 100][lvl as usize];
                }
            });
            w::form_row(ui, t, "Brightness", |ui| {
                let mut lvl = (self.brightness.clamp(0, 100) as f64 / 25.0).round() as i64;
                if ui.add(egui::Slider::new(&mut lvl, 0..=4).custom_formatter(|v, _| format!("{}%", v as i64 * 25))).changed() {
                    self.brightness = lvl * 25;
                }
            });
            w::form_row(ui, t, "Direction", |ui| {
                w::combo(ui, "sync_dir", &mut self.direction, &w::pairs(&[("cw", "Clockwise"), ("ccw", "Counter-clockwise")]), 180.0);
            });
            w::form_row(ui, t, "", |ui| {
                ui.set_max_width(420.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new("While this is on, the ticked devices run this effect and ignore their own. The % beside each device dims just that device. Untick an AIO's pump ring to light it just before its fans. A sleeve set to strips moves strip by strip.")
                            .small()
                            .color(t.muted),
                    )
                    .wrap(),
                );
            });
        });
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if w::primary_button(ui, t, "Apply").clicked() {
                sh.cfg.as_object_mut().unwrap().insert("sync".into(), self.spec());
                sh.push_config();
            }
        });
    }
}

impl Lighting {
    fn show_spec(&mut self, spec: &Value) {
        self.effect = spec.s_or("effect", "static").to_string();
        let mut colors: Vec<String> = spec.get("colors").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default();
        if colors.is_empty() {
            colors.push("#ff0000".into());
        }
        colors.truncate(6);
        self.colors = colors;
        self.speed = spec.f_or("speed", 50.0) as i64;
        self.brightness = spec.f_or("brightness", 100.0) as i64;
        self.direction = spec.s_or("direction", "cw").to_string();
    }

    /// Load a whole device spec, parts included.
    fn load_spec(&mut self, spec: &Value) {
        self.regions = spec.get("regions").and_then(|r| r.as_object()).cloned().unwrap_or_default();
        self.whole = effects::part_spec(spec, "");
        self.part.clear();
        let whole = self.whole.clone();
        self.show_spec(&whole);
    }

    /// The fields as they stand.
    fn fields(&self) -> Value {
        json!({"effect": self.effect, "colors": self.colors, "speed": self.speed, "brightness": self.brightness, "direction": self.direction})
    }

    /// Keep the fields in the slot being edited.
    fn commit(&mut self) {
        let cur = self.fields();
        if self.part.is_empty() {
            self.whole = cur;
        } else if self.regions.contains_key(&self.part) {
            self.regions.insert(self.part.clone(), cur);
        }
    }

    fn switch_part(&mut self, part: &str) {
        self.commit();
        self.part = part.to_string();
        let spec = if part.is_empty() { self.whole.clone() } else { self.regions.get(part).cloned().unwrap_or_else(|| self.whole.clone()) };
        self.show_spec(&spec);
    }

    /// The device spec: the whole-fan effect plus any parts with their own.
    fn spec(&self) -> Value {
        let mut whole = if self.part.is_empty() { self.fields() } else { self.whole.clone() };
        let mut regions = self.regions.clone();
        if !self.part.is_empty() && regions.contains_key(&self.part) {
            regions.insert(self.part.clone(), self.fields());
        }
        if !regions.is_empty() {
            whole["regions"] = Value::Object(regions);
        }
        whole
    }

    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
        let mut targets: Vec<(String, Vec<usize>, Vec<String>, bool)> = vec![("*".into(), vec![24, 24, 24], vec![], false)];
        // OpenRGB zones per target: (name, leds, min, max, resizable)
        let mut zone_infos: Vec<Vec<(String, u64, u64, u64, bool)>> = vec![vec![]];
        // Devices whose headers can be laid out in strips (LConnect's own NZXT driver).
        let mut strip_ok = vec![false];
        let mut labels = vec!["All devices (global)".to_string()];
        for d in sh.devices() {
            let zones: Vec<usize> = d.get("zones").and_then(|z| z.as_array()).map(|a| a.iter().filter_map(|n| n.as_u64()).map(|n| n as usize).collect()).unwrap_or_default();
            let ty = d.s_or("type", "");
            if zones.is_empty() || (ty == "openrgb" && !d.b("controlled")) {
                continue;
            }
            let kind = match ty {
                "wireless" => "wireless",
                "lcd" => "AIO ring",
                "ledring" => "ARGB",
                "openrgb" => "OpenRGB",
                "nzxt" => "NZXT",
                o => o,
            };
            let sent = d.get("parts").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
            // The Python service doesn't send "parts", so work them out from the fan kind.
            let parts = sent.clone().unwrap_or_else(|| inferred_parts(&d, &zones));
            let old_service = sent.is_none() && !parts.is_empty();
            labels.push(format!("{}  ·  {kind}", d.s_or("display", "?")));
            targets.push((d.s_or("id", "").to_string(), zones, parts, old_service));
            strip_ok.push(ty == "nzxt");
            zone_infos.push(
                d.get("zone_info")
                    .and_then(|z| z.as_array())
                    .map(|a| {
                        a.iter()
                            .map(|z| {
                                let n = |k: &str| z.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                                (z.s_or("name", "?").to_string(), n("leds"), n("min"), n("max"), z.b("resizable"))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            );
        }
        // The global effect can set parts too, for every fan that has them.
        let mut all_parts: Vec<String> = Vec::new();
        for (key, _) in effects::PARTS {
            if targets.iter().any(|t| t.2.iter().any(|p| p == key)) {
                all_parts.push(key.to_string());
            }
        }
        targets[0].3 = targets.iter().any(|t| t.3);
        targets[0].2 = all_parts;
        // Lian Li fans and AIOs, and what LConnect streams (RAM, ARGB headers, the sleeve),
        // can take part in device order
        let sync_devices: Vec<(String, String)> = targets
            .iter()
            .zip(&labels)
            .skip(1)
            .filter(|(t, _)| sh.devices().iter().any(|d| d.s("id") == Some(&t.0) && matches!(d.s("type"), Some("wireless" | "openrgb" | "nzxt" | "ledring"))))
            .flat_map(|(t, l)| {
                let name = l.split("  ·  ").next().unwrap_or(l).to_string();
                let mut v = vec![(t.0.clone(), if t.2.iter().any(|p| p == "pump") { format!("{name}: fans") } else { name.clone() })];
                // an AIO's pump ring can take its own place in the order
                if t.2.iter().any(|p| p == "pump") {
                    v.push((format!("{}#pump", t.0), format!("{name}: pump ring")));
                }
                v
            })
            .collect();
        let sync_on = sh.cfg.get("sync").is_some_and(|s| config::truthy(s.get("enabled")));
        labels.push(format!("Device order (sync){}", if sync_on { "  ·  on" } else { "" }));
        if self.row == labels.len() - 1 {
            ui.horizontal_top(|ui| {
                target_list(ui, t, "light_targets", &labels, &mut self.row, 280.0);
                ui.vertical(|ui| self.sync.ui(ui, sh, t, &sync_devices));
            });
            return;
        }
        self.row = self.row.min(targets.len() - 1);
        let (dev_id, zones, parts, old_service) = targets[self.row].clone();
        let zinfo = zone_infos[self.row].clone();
        let can_strip = strip_ok[self.row];
        let is_zones = parts.iter().any(|p| p.starts_with("zone:"));
        let part_label = |key: &str| -> String {
            if let Some(i) = key.strip_prefix("zone:").and_then(|i| i.parse::<usize>().ok()) {
                return zinfo.get(i).map(|z| z.0.clone()).unwrap_or_else(|| format!("Zone {i}"));
            }
            effects::PARTS.iter().find(|p| p.0 == key).map(|p| p.1.to_string()).unwrap_or_else(|| key.to_string())
        };
        let whole_word = if is_zones { "device" } else { "fan" };
        let layout = (!parts.is_empty() && !is_zones).then(|| {
            let pump = parts.iter().any(|p| p == "pump");
            let fans = if dev_id == "*" { zones.len() } else { zones.len().saturating_sub(usize::from(pump)) };
            effects::ClLayout { pump, fans }
        });
        let light = sh.cfg.get("lighting").cloned().unwrap_or(Value::Null);
        if self.loaded.as_ref() != Some(&(dev_id.clone(), sh.config_gen)) {
            let own = light.get(&dev_id).is_some();
            let spec = light.get(&dev_id).filter(|v| config::truthy(Some(v))).or(light.get("*").filter(|v| config::truthy(Some(v)))).cloned().unwrap_or(json!({"effect": "static", "colors": ["#ffffff"]}));
            self.follow = !own && dev_id != "*";
            // After Apply (or any config change) stay on the part being edited, so the
            // next change doesn't land on the whole fan by mistake.
            let same_device = self.loaded.as_ref().map(|l| l.0 == dev_id).unwrap_or(false);
            let part = std::mem::take(&mut self.part);
            self.load_spec(&spec);
            if same_device && !part.is_empty() && parts.contains(&part) {
                self.part = part.clone();
                let shown = self.regions.get(&part).cloned().unwrap_or_else(|| self.whole.clone());
                self.show_spec(&shown);
            }
            self.loaded = Some((dev_id.clone(), sh.config_gen));
        }
        if !self.part.is_empty() && !parts.contains(&self.part) {
            self.switch_part("");
        }
        let zone_sel = self.part.strip_prefix("zone:").and_then(|i| i.parse::<usize>().ok()).and_then(|i| zinfo.get(i).cloned().map(|z| (i, z)));
        ui.horizontal_top(|ui| {
            target_list(ui, t, "light_targets", &labels, &mut self.row, 280.0);
            ui.vertical(|ui| {
                w::card(ui, t, |ui| {
                    w::card_title(ui, t, "Effect");
                    ui.add_space(6.0);
                    let in_sync = sh.cfg.get("sync").filter(|s| config::truthy(s.get("enabled"))).is_some_and(|s| {
                        let has = |k: &str| s.get(k).and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(dev_id.as_str())));
                        has("order") && !has("skip")
                    });
                    if in_sync {
                        w::form_row(ui, t, "", |ui| {
                            ui.label(egui::RichText::new("This device runs the Device order effect while sync is on.").small().color(t.muted));
                        });
                    }
                    if dev_id != "*" {
                        w::form_row(ui, t, "", |ui| {
                            if ui.checkbox(&mut self.follow, "Use the global effect").changed() && self.follow {
                                let g = light.get("*").cloned().unwrap_or(json!({}));
                                self.load_spec(&g);
                            }
                        });
                    }
                    if !parts.is_empty() {
                        w::form_row(ui, t, if is_zones { "Zone" } else { "Part" }, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let mut pick = None;
                                if ui.selectable_label(self.part.is_empty(), format!("Whole {whole_word}")).clicked() {
                                    pick = Some(String::new());
                                }
                                for key in &parts {
                                    if ui.selectable_label(self.part == *key, part_label(key)).clicked() {
                                        pick = Some(key.clone());
                                    }
                                }
                                if let Some(p) = pick.filter(|p| *p != self.part) {
                                    self.switch_part(&p);
                                }
                            });
                        });
                        if old_service {
                            w::form_row(ui, t, "", |ui| {
                                ui.set_max_width(420.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new("Your LConnect service is the Python one, which lights the whole fan. Hub and outer ring take their own effect once the Rust service runs.")
                                            .small()
                                            .color(t.muted),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    }
                    if !self.part.is_empty() {
                        let mut same = !self.regions.contains_key(&self.part);
                        w::form_row(ui, t, "", |ui| {
                            if ui.checkbox(&mut same, format!("Same as the whole {whole_word}")).changed() {
                                if same {
                                    self.regions.remove(&self.part);
                                    let whole = self.whole.clone();
                                    self.show_spec(&whole);
                                } else {
                                    self.regions.insert(self.part.clone(), self.fields());
                                    self.follow = false;
                                }
                            }
                        });
                        // Editing a part's controls gives it its own effect, so the box is only
                        // needed to go back to the whole-fan effect.
                    }
                    // CL fans run L-Connect 3's effects: show a saved LConnect effect as
                    // the L-Connect one it runs as
                    // every device takes L-Connect's effects, so they all match
                    let lc_part = true;
                    if lc_part && !matches!(self.effect.as_str(), "off" | "none") && !crate::lcfx::is_lc(&self.effect) {
                        self.effect = crate::lcfx::equivalent(&self.effect).to_string();
                    }
                    let before = self.fields();
                    // A motherboard ARGB header: OpenRGB can't tell how many LEDs are on it.
                    if let Some((zi, (_, leds, min, max, true))) = zone_sel.clone() {
                        let set = sh.cfg.get("zone_sizes").and_then(|z| z.get(&dev_id)).and_then(|z| z.get(zi.to_string())).and_then(|v| v.as_u64());
                        let key = (dev_id.clone(), self.part.clone(), sh.config_gen);
                        if self.zone_leds_for.as_ref() != Some(&key) {
                            self.zone_leds = set.unwrap_or(leds) as i64;
                            self.zone_rows = sh.cfg.get("zone_rows").and_then(|z| z.get(&dev_id)).and_then(|z| z.get(zi.to_string())).and_then(|v| v.as_u64()).unwrap_or(0) as i64;
                            self.zone_leds_for = Some(key);
                        }
                        w::form_row(ui, t, "LEDs", |ui| {
                            ui.add(egui::DragValue::new(&mut self.zone_leds).range(min as i64..=max as i64));
                        });
                        if can_strip {
                            w::form_row(ui, t, "Strips", |ui| {
                                ui.add(egui::DragValue::new(&mut self.zone_rows).range(0..=self.zone_leds.max(0)));
                                ui.label(egui::RichText::new(if self.zone_rows > 0 { "effects move strip by strip" } else { "0 = LED by LED" }).small().color(t.muted));
                            });
                        }
                        if leds == 0 && set.is_none() {
                            w::form_row(ui, t, "", |ui| {
                                ui.set_max_width(420.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new("Nothing tells LConnect how many LEDs are on this header, so it sends none. Set the count (a guess on the high side is fine), then Apply.")
                                            .small()
                                            .color(t.muted),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    }
                    ui.scope(|ui| {
                        // CL fans, HydroShift fans and its pump ring get L-Connect 3's own list
                        let mut effects: Vec<(String, String)> = if lc_part {
                            let pump_only = if self.part == "pump" { crate::lcfx::PUMP_ONLY } else { &[] };
                            let mut v: Vec<(String, String)> = crate::lcfx::MODES.iter().chain(pump_only).map(|m| (m.0.to_string(), m.1.to_string())).collect();
                            v.push(("off".into(), "Off".into()));
                            v
                        } else {
                            w::pairs(effects::EFFECTS)
                        };
                        if !self.part.starts_with("zone:") {
                            effects.push(("none".into(), "Don't control".into()));
                        }
                        w::form_row(ui, t, "Effect", |ui| {
                            w::combo(ui, "light_effect", &mut self.effect, &effects, 220.0);
                        });
                        w::form_row(ui, t, "Colours", |ui| {
                            for c in self.colors.iter_mut() {
                                w::color_button(ui, c);
                            }
                            let max_colors = if lc_part { 4 } else { 6 };
                            self.colors.truncate(max_colors);
                            if ui.add_enabled(self.colors.len() < max_colors, egui::Button::new("+").min_size(egui::vec2(32.0, 26.0))).clicked() {
                                self.colors.push("#ffffff".into());
                            }
                            if ui.add_enabled(self.colors.len() > 1, egui::Button::new("−").min_size(egui::vec2(32.0, 26.0))).clicked() {
                                self.colors.pop();
                            }
                        });
                        // fans: L-Connect's five steps; streamed devices take any brightness
                        let stepped_brightness = layout.is_some();
                        if lc_part {
                            // L-Connect's five speed and brightness steps
                            w::form_row(ui, t, "Speed", |ui| {
                                let mut lvl = (((self.speed.clamp(1, 100) - 1) as f64 / 99.0) * 4.0).round() as i64;
                                if ui.add(egui::Slider::new(&mut lvl, 0..=4).custom_formatter(|v, _| format!("{}", v as i64 + 1))).changed() {
                                    self.speed = [1, 25, 50, 75, 100][lvl as usize];
                                }
                            });
                            w::form_row(ui, t, "Brightness", |ui| {
                                if stepped_brightness {
                                    let mut lvl = (self.brightness.clamp(0, 100) as f64 / 25.0).round() as i64;
                                    if ui.add(egui::Slider::new(&mut lvl, 0..=4).custom_formatter(|v, _| format!("{}%", v as i64 * 25))).changed() {
                                        self.brightness = lvl * 25;
                                    }
                                } else {
                                    w::slider(ui, &mut self.brightness, 0, 100, "%");
                                }
                            });
                        } else {
                            w::form_row(ui, t, "Speed", |ui| {
                                w::slider(ui, &mut self.speed, 1, 100, "");
                            });
                            w::form_row(ui, t, "Brightness", |ui| {
                                w::slider(ui, &mut self.brightness, 0, 100, "%");
                            });
                        }
                        w::form_row(ui, t, "Direction", |ui| {
                            w::combo(ui, "light_dir", &mut self.direction, &w::pairs(&[("cw", "Clockwise"), ("ccw", "Counter-clockwise")]), 180.0);
                        });
                    });
                    if !self.part.is_empty() && !self.regions.contains_key(&self.part) && self.fields() != before {
                        self.regions.insert(self.part.clone(), self.fields());
                        self.follow = false;
                    }
                    ui.add_space(8.0);
                    match layout {
                        Some(l) => self.preview.show_cl(ui, t, &self.spec(), l),
                        None => self.preview.show(ui, t, &self.spec(), &zones),
                    }
                });
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let apply = w::primary_button(ui, t, "Apply").clicked();
                    let all = w::button(ui, "Apply to all devices").clicked();
                    if apply || all {
                        if let Some((zi, (_, _, _, _, true))) = zone_sel.clone() {
                            let sizes = config::child(config::child(&mut sh.cfg, "zone_sizes"), &dev_id);
                            sizes.as_object_mut().unwrap().insert(zi.to_string(), json!(self.zone_leds.max(0)));
                            if can_strip {
                                let rows = config::child(config::child(&mut sh.cfg, "zone_rows"), &dev_id);
                                rows.as_object_mut().unwrap().insert(zi.to_string(), json!(self.zone_rows.clamp(0, self.zone_leds.max(0))));
                            }
                        }
                        let spec = self.spec();
                        let light = config::child(&mut sh.cfg, "lighting");
                        let o = light.as_object_mut().unwrap();
                        if all {
                            o.clear();
                            o.insert("*".into(), spec);
                        } else if dev_id != "*" && self.follow {
                            o.remove(&dev_id);
                        } else {
                            o.insert(dev_id.clone(), spec);
                        }
                        sh.push_config();
                    }
                });
            });
        });
    }
}

// ---------------------------------------------------------------------------
#[derive(Default)]
pub struct RamCooler {
    row: usize,
    loaded: Option<(String, u64)>,
    mode: String,
    color: String,
    brightness: i64,
    display: String,
    circulate: bool,
    interval: i64,
    unit: String,
    preview: Mc3Preview,
}

impl RamCooler {
    fn spec(&self) -> Value {
        json!({
            "mode": self.mode, "color": self.color, "brightness": self.brightness, "display": self.display,
            "circulate": self.circulate, "interval": self.interval, "unit": self.unit,
        })
    }

    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
        let coolers: Vec<Value> = sh.devices().into_iter().filter(|d| d.s("type") == Some("thermalright")).collect();
        let targets: Vec<String> = if coolers.is_empty() { vec!["*".into()] } else { coolers.iter().map(|d| d.s_or("id", "").to_string()).collect() };
        let labels: Vec<String> = if coolers.is_empty() {
            vec!["No Thermalright device found (settings apply when one appears)".into()]
        } else {
            coolers.iter().map(|d| d.s_or("display", "?").to_string()).collect()
        };
        self.row = self.row.min(targets.len() - 1);
        let dev = targets[self.row].clone();
        if self.loaded.as_ref() != Some(&(dev.clone(), sh.config_gen)) {
            let spec = tr::spec_for(&sh.cfg, &dev);
            self.mode = spec.s_or("mode", "sync").to_string();
            self.color = spec.s_or("color", "#ffffff").to_string();
            self.brightness = spec.f_or("brightness", 100.0) as i64;
            self.display = spec.s_or("display", "temp").to_string();
            self.circulate = spec.b("circulate");
            self.interval = spec.f("interval").filter(|v| *v != 0.0).unwrap_or(2.0) as i64;
            self.unit = spec.s_or("unit", "C").to_string();
            self.loaded = Some((dev.clone(), sh.config_gen));
        }
        let v = sh.values.clone();
        ui.horizontal_top(|ui| {
            target_list(ui, t, "mc3_targets", &labels, &mut self.row, 280.0);
            ui.vertical(|ui| {
                let light = sh.cfg.get("lighting");
                let global = light.and_then(|l| l.get(&dev).filter(|x| config::truthy(Some(x))).or(l.get("*")));
                self.preview.show(ui, t, &self.spec(), &w::readings(&v), global);
                let fmt = |k: &str, digits: usize, unit: &str| match v.get(k).and_then(|x| x.as_f64()) {
                    Some(x) => format!("{x:.digits$}{unit}"),
                    None => "--".into(),
                };
                w::muted(
                    ui,
                    t,
                    format!(
                        "Memory: {} · {} · {} · load {}",
                        fmt("mem_temp", 0, " °C"),
                        fmt("mem_speed", 0, " MT/s"),
                        fmt("mem_used_gb", 1, " GB used"),
                        fmt("ram_used", 0, "%")
                    ),
                );
                if v.get("mem_temp").and_then(|x| x.as_f64()).is_none() {
                    let note = if cfg!(windows) {
                        format!(
                            "No RAM temperature: {}",
                            sensor_problem(sh, "RAM temperature").unwrap_or_else(|| "it needs the PawnIO driver and LConnect running as administrator.".into())
                        )
                    } else {
                        "No memory temperature sensor found (spd5118 / jc42).".to_string()
                    };
                    w::muted(ui, t, note);
                }
                ui.add_space(10.0);
                w::card(ui, t, |ui| {
                    w::card_title(ui, t, "Color setting");
                    ui.add_space(6.0);
                    w::form_row(ui, t, "Mode", |ui| {
                        w::combo(ui, "mc3_mode", &mut self.mode, &w::pairs(tr::MODES), 220.0);
                    });
                    w::form_row(ui, t, "Colour", |ui| {
                        w::color_button(ui, &mut self.color);
                        for c in tr::PRESET_COLORS {
                            if w::swatch(ui, t, c).clicked() {
                                self.color = c.to_string();
                                if ["sync", "off", "color_cycle", "rainbow", "temperature", "load"].contains(&self.mode.as_str()) {
                                    self.mode = "static".into();
                                }
                            }
                        }
                    });
                    w::form_row(ui, t, "Brightness", |ui| {
                        w::slider(ui, &mut self.brightness, 0, 100, "%");
                    });
                    let hint = match self.mode.as_str() {
                        "sync" => "Uses the effect from the Lighting page, so the RAM cooler matches your fans.",
                        "temperature" => "Colour by memory temperature: below 30 cyan, 50 green, 70 yellow, 90 orange, above red.",
                        "load" => "Colour by memory use (%): below 30 cyan, 50 green, 70 yellow, 90 orange, above red.",
                        _ => "",
                    };
                    if !hint.is_empty() {
                        w::form_row(ui, t, "", |ui| {
                            w::muted(ui, t, hint);
                        });
                    }
                });
                ui.add_space(10.0);
                w::card(ui, t, |ui| {
                    w::card_title(ui, t, "Display selection");
                    ui.add_space(6.0);
                    w::form_row(ui, t, "Show", |ui| {
                        ui.add_enabled_ui(!self.circulate, |ui| {
                            w::combo(ui, "mc3_display", &mut self.display, &w::pairs(&[("temp", "Temp (°C/°F)"), ("speed", "Speed (MT/s)"), ("used", "Used (GB)")]), 180.0);
                        });
                    });
                    w::form_row(ui, t, "", |ui| {
                        ui.checkbox(&mut self.circulate, "Circulate every");
                        ui.add_enabled(self.circulate, egui::DragValue::new(&mut self.interval).range(1..=60).suffix(" s"));
                    });
                    w::form_row(ui, t, "Temperature unit", |ui| {
                        w::combo(ui, "mc3_unit", &mut self.unit, &w::pairs(&[("C", "°C"), ("F", "°F")]), 80.0);
                    });
                });
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let apply = w::primary_button(ui, t, "Apply").clicked();
                    let all = w::button(ui, "Apply to all").clicked();
                    if apply || all {
                        let spec = self.spec();
                        let section = config::child(&mut sh.cfg, "thermalright");
                        let o = section.as_object_mut().unwrap();
                        if all || dev == "*" {
                            o.clear();
                            o.insert("*".into(), spec);
                        } else {
                            let e = o.entry(dev.clone()).or_insert_with(config::obj);
                            if !e.is_object() {
                                *e = config::obj();
                            }
                            for (k, val) in spec.as_object().unwrap() {
                                e[k] = val.clone();
                            }
                        }
                        sh.push_config();
                    }
                });
            });
        });
    }
}

// ---------------------------------------------------------------------------
#[derive(Default)]
pub struct Settings {
    loaded: u64,
    enabled: bool,
    follow: bool,
    host: String,
    port: i64,
    cpu_src: String,
    gpu_src: String,
    /// (id, label, owned, rule) for each OpenRGB device seen, and whether it's ticked.
    seen: Vec<(String, String, bool, Option<String>)>,
    ticked: std::collections::BTreeSet<String>,
    rules: Vec<String>,
}

impl Settings {
    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
        if self.loaded != sh.config_gen || self.loaded == 0 {
            let o = sh.cfg.get("openrgb").cloned().unwrap_or(json!({}));
            self.enabled = o.get("enabled").map(|v| config::truthy(Some(v))).unwrap_or(true);
            self.follow = o.get("follow_global").map(|v| config::truthy(Some(v))).unwrap_or(true);
            self.host = o.s_or("host", "127.0.0.1").to_string();
            self.port = o.f_or("port", 6742.0) as i64;
            let s = sh.cfg.get("sensors").cloned().unwrap_or(json!({}));
            self.cpu_src = s.s_or("cpu_temp", "auto").to_string();
            self.gpu_src = s.s_or("gpu_temp", "auto").to_string();
            self.loaded = sh.config_gen.max(1);
            self.seen.clear();
        }
        // OpenRGB devices: refresh the list only when the set of devices changes
        let devs: Vec<Value> = sh.devices().into_iter().filter(|d| d.s("type") == Some("openrgb")).collect();
        self.rules = sh.status.get("openrgb").and_then(|o| o.get("selectors")).and_then(|s| s.as_array()).map(|a| {
            a.iter().filter_map(|s| s.as_str()).filter(|s| s.to_lowercase().starts_with("type:")).map(String::from).collect()
        }).unwrap_or_default();
        let ids: Vec<&str> = devs.iter().map(|d| d.s_or("id", "")).collect();
        if ids != self.seen.iter().map(|s| s.0.as_str()).collect::<Vec<_>>() {
            self.seen = devs
                .iter()
                .map(|d| {
                    let kind = d.s_or("type_name", "");
                    let disp = d.s_or("display", "?");
                    let label = if kind.is_empty() { disp.to_string() } else { format!("{disp}  ·  {kind}") };
                    let rule = self.rules.iter().find(|r| selector_matches(r, d)).cloned();
                    (d.s_or("id", "").to_string(), label, d.b("owned_by_lconnect"), rule)
                })
                .collect();
            self.ticked = devs.iter().filter(|d| d.b("controlled")).map(|d| d.s_or("id", "").to_string()).collect();
        }

        w::card(ui, t, |ui| {
            w::card_title(ui, t, "OpenRGB (non Lian Li devices)");
            ui.add_space(6.0);
            ui.checkbox(&mut self.enabled, "Control devices through the OpenRGB SDK server");
            ui.checkbox(&mut self.follow, "OpenRGB devices follow the global effect");
            w::form_row(ui, t, "Host", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.host).desired_width(220.0));
            });
            w::form_row(ui, t, "Port", |ui| {
                ui.add(egui::DragValue::new(&mut self.port).range(1..=65535));
            });
            ui.label("Devices LConnect controls");
            egui::Frame::new().fill(t.input).corner_radius(egui::CornerRadius::same(8)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(120.0);
                if self.seen.is_empty() {
                    w::muted(ui, t, "No OpenRGB devices seen yet.");
                }
                for (id, label, owned, rule) in &self.seen {
                    if *owned {
                        ui.add_enabled(false, egui::Checkbox::new(&mut false, label.as_str())).on_disabled_hover_text("LConnect drives this device directly, not through OpenRGB");
                    } else if let Some(r) = rule {
                        ui.add_enabled(false, egui::Checkbox::new(&mut true, label.as_str())).on_disabled_hover_text(format!("Selected by the rule '{r}' in the config"));
                    } else {
                        let mut on = self.ticked.contains(id);
                        if ui.checkbox(&mut on, label.as_str()).changed() {
                            if on {
                                self.ticked.insert(id.clone());
                            } else {
                                self.ticked.remove(id);
                            }
                        }
                    }
                }
            });
            w::muted(
                ui,
                t,
                "Only ticked devices are touched; everything else stays under OpenRGB's own control. Start OpenRGB with its SDK server (openrgb --server, or services.hardware.openrgb on NixOS). Lian Li hardware LConnect drives itself is never controlled through OpenRGB.",
            );
        });
        ui.add_space(14.0);
        w::card(ui, t, |ui| {
            w::card_title(ui, t, "Temperature sources");
            ui.add_space(6.0);
            let mut src: Vec<String> = if sh.sources.is_empty() { vec!["auto".into()] } else { sh.sources.clone() };
            for s in [&self.cpu_src, &self.gpu_src] {
                if !src.contains(s) {
                    src.push(s.clone());
                }
            }
            let items: Vec<(String, String)> = src.iter().map(|s| (s.clone(), s.clone())).collect();
            w::form_row(ui, t, "CPU temperature", |ui| {
                w::combo(ui, "cpu_src", &mut self.cpu_src, &items, 260.0);
            });
            w::form_row(ui, t, "GPU temperature", |ui| {
                w::combo(ui, "gpu_src", &mut self.gpu_src, &items, 260.0);
            });
        });
        ui.add_space(14.0);
        w::card(ui, t, |ui| {
            w::card_title(ui, t, "Appearance");
            ui.add_space(6.0);
            let env = theme::env_overrides();
            w::form_row(ui, t, "Theme", |ui| {
                let mut choice = sh.theme.choice.to_string();
                let items: Vec<(String, String)> = theme::CHOICES.iter().map(|c| (c.to_string(), theme::label(c).to_string())).collect();
                ui.add_enabled_ui(!env, |ui| {
                    if w::combo(ui, "theme", &mut choice, &items, 200.0) {
                        sh.theme.set_choice(ui.ctx(), &choice);
                    }
                });
            });
            let name = theme::label(sh.theme.name).to_lowercase();
            let note = if env {
                format!("Showing {name}, set by LCONNECT_THEME for this run.")
            } else if sh.theme.choice == "system" {
                match sh.theme.system {
                    Some(s) => format!("Your desktop prefers {s}, so LConnect is {name}."),
                    None => "Your desktop doesn't say whether it prefers light or dark, so LConnect stays dark.".into(),
                }
            } else {
                "Saved for this computer. The change applies straight away.".into()
            };
            w::muted(ui, t, note);
        });
        ui.add_space(14.0);
        w::card(ui, t, |ui| {
            w::card_title(ui, t, "Service");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let text = if sh.status.is_null() { "Daemon not connected".to_string() } else { format!("Daemon connected via {}", sh.socket) };
                w::muted(ui, t, text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    #[cfg(windows)]
                    {
                        if w::button(ui, "Don't start with Windows").clicked() {
                            sh.autostart(false);
                        }
                        if w::button(ui, "Start with Windows").clicked() {
                            sh.autostart(true);
                        }
                    }
                    #[cfg(not(windows))]
                    if w::button(ui, "Start at login").clicked() {
                        sh.systemctl(&["enable", "--now", "lconnect.service"]);
                    }
                    if w::button(ui, "Start daemon").clicked() {
                        sh.start_daemon();
                    }
                });
            });
        });
        ui.add_space(14.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if w::primary_button(ui, t, "Save settings").clicked() {
                self.save(sh);
            }
        });
        ui.add_space(14.0);
        w::muted(ui, t, format!("LConnect {} · config {}", crate::VERSION, config::config_path().display()));
    }

    fn save(&mut self, sh: &mut Shared) {
        let old = sh.cfg.get("openrgb").cloned().unwrap_or(json!({}));
        let mut devices = old.get("devices").cloned().unwrap_or(Value::Null);
        if !self.seen.is_empty() {
            // keep "type:" rules from the config or NixOS, then the ticked devices
            let mut list: Vec<Value> = self.rules.iter().map(|r| json!(r)).collect();
            for (id, _, owned, rule) in &self.seen {
                if !owned && rule.is_none() && self.ticked.contains(id) {
                    list.push(json!(id));
                }
            }
            devices = Value::Array(list);
        }
        let host = if self.host.trim().is_empty() { "127.0.0.1".to_string() } else { self.host.trim().to_string() };
        sh.cfg["openrgb"] = json!({"enabled": self.enabled, "follow_global": self.follow, "host": host, "port": self.port, "devices": devices});
        sh.cfg["sensors"] = json!({"cpu_temp": self.cpu_src, "gpu_temp": self.gpu_src});
        sh.push_config();
    }
}

/// Parts of a CL-style wireless fan, for a service that doesn't report them.
fn inferred_parts(d: &Value, zones: &[usize]) -> Vec<String> {
    let cl = matches!(d.s_or("kind", ""), "cl" | "clv2" | "h2s" | "h2c");
    if d.s_or("type", "") != "wireless" || !cl || zones.iter().any(|&z| z != 24) {
        return Vec::new();
    }
    let mut parts = Vec::new();
    if d.b("is_aio") {
        parts.push("pump".to_string());
    }
    parts.push("hub".to_string());
    parts.push("ring".to_string());
    parts
}
