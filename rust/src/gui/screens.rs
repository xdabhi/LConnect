//! Screens page and the drag-and-drop LCD layout editor (gui/layout_editor.py).

use super::theme::Tokens;
use super::widgets::{self as w};
use super::Shared;
use crate::config::{self, Get};
use crate::layout::{self, Module, Values};
use crate::render;
use crate::sensors::{metric_info, METRICS};
use egui::{pos2, vec2, Color32, CornerRadius, Rect, Sense, Shape, Stroke, StrokeKind, Ui};
use image::RgbImage;
use serde_json::{json, Value};

const CLOCK_FORMATS: [&str; 7] = ["%H:%M", "%H:%M:%S", "%I:%M %p", "%a %d %b", "%A", "%d/%m/%Y", "%B %d"];
const SNAP_PX: f64 = 6.0;

fn values_of(v: &Value) -> Values {
    v.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_f64())).collect()).unwrap_or_default()
}

fn hex_of(v: &Value, default: (u8, u8, u8)) -> String {
    crate::effects::to_hex(layout::color(v, default))
}

fn module_title(m: &Module) -> String {
    let kind = layout::MODULE_TYPES.iter().find(|(k, _)| *k == m.kind).map(|(_, v)| *v).unwrap_or(&m.kind);
    let what = match m.kind.as_str() {
        "gauge" | "value" | "bar" => {
            if m.label.is_empty() {
                metric_info(&m.metric).map(|(l, _)| l.to_string()).unwrap_or_else(|| m.metric.clone())
            } else {
                m.label.clone()
            }
        }
        "clock" => {
            if m.style == "analog" {
                "analog".into()
            } else {
                m.format.clone()
            }
        }
        "text" => m.text.chars().take(20).collect(),
        _ => layout::styles("line").iter().find(|(k, _)| *k == m.style).map(|(_, v)| v.to_lowercase()).unwrap_or_default(),
    };
    format!("{kind}: {what}")
}

fn anchor_label(a: &str) -> String {
    if a == "mm" {
        return "centre".into();
    }
    let name = |c: char| match c {
        'l' => "left",
        'm' => "centre",
        'r' => "right",
        't' => "top",
        _ => "bottom",
    };
    let c: Vec<char> = a.chars().collect();
    format!("{} {}", name(c[1]), name(c[0])).replace("centre ", "").replace(" centre", "")
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

/// Set when the last Browse found no file chooser to open (Linux, no portal).
static PICK_NOTE: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// Browse runs the file chooser on its own thread, so the window keeps drawing (and
/// the desktop doesn't call it frozen) while the chooser is open.
/// (which Browse asked, its answer once the chooser has closed)
static PICKING: std::sync::Mutex<Option<(&'static str, Option<Option<String>>)>> = std::sync::Mutex::new(None);

/// Open the file chooser for `key` unless one is already open.
fn pick_file(key: &'static str, title: &str, filters: &[(&str, &[&str])]) {
    let mut picking = PICKING.lock().unwrap();
    if picking.as_ref().is_some_and(|p| p.1.is_none()) {
        return; // one is open already
    }
    *picking = Some((key, None));
    let title = title.to_string();
    let filters: Vec<(String, Vec<String>)> = filters.iter().map(|(n, e)| (n.to_string(), e.iter().map(|x| x.to_string()).collect())).collect();
    std::thread::spawn(move || {
        let mut d = rfd::FileDialog::new().set_title(&title);
        d = d.set_directory(crate::config::home());
        for (name, exts) in &filters {
            d = d.add_filter(name, exts);
        }
        let asked = std::time::Instant::now();
        let picked = d.pick_file().map(|p| p.display().to_string());
        // On Linux the chooser comes from the desktop's file-chooser portal. With none
        // running it returns at once with nothing: say so instead of doing nothing.
        let none_shown = cfg!(target_os = "linux") && picked.is_none() && asked.elapsed() < std::time::Duration::from_millis(400);
        *PICK_NOTE.lock().unwrap() = none_shown.then_some("No file chooser opened: the desktop has no file-chooser portal (on Hyprland, add xdg-desktop-portal-gtk). You can type the file's path instead.");
        if let Some(p) = PICKING.lock().unwrap().as_mut() {
            p.1 = Some(picked);
        }
    });
}

/// The file chosen for `key`, once its chooser has closed. Keeps the window redrawing
/// while it is open.
fn picked_file(ui: &Ui, key: &'static str) -> Option<String> {
    let mut picking = PICKING.lock().unwrap();
    match picking.as_ref() {
        Some((k, None)) if *k == key => {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            None
        }
        Some((k, Some(_))) if *k == key => picking.take().and_then(|p| p.1.flatten()),
        _ => None,
    }
}

fn picking(key: &'static str) -> bool {
    PICKING.lock().unwrap().as_ref().is_some_and(|p| p.0 == key && p.1.is_none())
}

fn pick_note(ui: &mut Ui, t: &Tokens) {
    if let Some(note) = *PICK_NOTE.lock().unwrap() {
        ui.add(egui::Label::new(egui::RichText::new(note).small().color(t.muted)).wrap());
    }
}

// ---------------------------------------------------------------------------
struct Drag {
    i: usize,
    sx: f64,
    sy: f64,
    mx: f64,
    my: f64,
    b: (f64, f64, f64, f64),
}

/// Edits a screen spec's ``modules``, ``bg_path``, ``bg_dim`` and ``font``.
pub struct LayoutEditor {
    lcd: (u32, u32),
    /// None = the classic layout built from the metrics list
    mods: Option<Vec<Value>>,
    pub bg_path: String,
    pub bg_dim: i64,
    pub font: String,
    current: i32,
    drag: Option<Drag>,
    guides: Vec<(char, f64)>,
    boxes: Vec<(i64, i64, i64, i64)>,
    ground: Option<RgbImage>,
    bg_cache: Option<((String, (u32, u32), u64), Option<RgbImage>)>,
    tex: Option<egui::TextureHandle>,
    key: String,
    metric_text: String,
    metric_for: i32,
}

impl Default for LayoutEditor {
    fn default() -> Self {
        LayoutEditor {
            lcd: (480, 480),
            mods: None,
            bg_path: String::new(),
            bg_dim: 0,
            font: String::new(),
            current: -1,
            drag: None,
            guides: vec![],
            boxes: vec![],
            ground: None,
            bg_cache: None,
            tex: None,
            key: String::new(),
            metric_text: String::new(),
            metric_for: -2,
        }
    }
}

impl LayoutEditor {
    pub fn load(&mut self, spec: &Value, lcd: (u32, u32)) {
        self.lcd = lcd;
        self.mods = spec.get("modules").and_then(|m| m.as_array()).cloned();
        self.bg_path = spec.s_or("bg_path", "").to_string();
        self.bg_dim = spec.f_or("bg_dim", 0.0) as i64;
        self.font = spec.s_or("font", "").to_string();
        self.current = 0;
        self.key.clear();
        self.metric_for = -2;
    }

    pub fn set_lcd(&mut self, lcd: (u32, u32)) {
        if lcd != self.lcd {
            self.lcd = lcd;
            self.bg_cache = None;
        }
    }

    pub fn fields(&self) -> Value {
        json!({"modules": self.mods, "bg_path": self.bg_path.trim(), "bg_dim": self.bg_dim, "font": self.font})
    }

    /// True while a module is being dragged on the canvas.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_classic(&self) -> bool {
        self.mods.is_none()
    }

    pub fn background_is_video(&self) -> bool {
        layout::background_kind(self.bg_path.trim()) == "video"
    }

    fn materialize(&mut self, spec: &Value) {
        if self.mods.is_none() {
            let mut s = spec.clone();
            s["modules"] = Value::Null;
            self.mods = Some(layout::default_modules(self.lcd, &s));
        }
    }

    fn set(&mut self, spec: &Value, key: &str, value: Value) {
        if self.current < 0 {
            return;
        }
        self.materialize(spec);
        let i = self.current as usize;
        if let Some(m) = self.mods.as_mut().and_then(|m| m.get_mut(i)) {
            m[key] = value;
        }
    }

    fn background_frame(&mut self, spec: &Value) -> Option<RgbImage> {
        let path = config::expand_user(spec.s_or("bg_path", "")).display().to_string();
        let kind = layout::background_kind(spec.s_or("bg_path", ""));
        if kind.is_empty() {
            return None;
        }
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        // a new video brightness also needs a new preview frame
        let mtime = mtime ^ ((spec.f_or("video_boost", 0.0) as u64) << 48);
        let key = (path.clone(), self.lcd, mtime);
        if let Some((k, img)) = &self.bg_cache {
            if *k == key {
                return img.clone();
            }
        }
        let bgc = layout::color(spec.get("background").unwrap_or(&Value::Null), (5, 7, 12));
        let img = if kind == "video" {
            render::VideoSource::new(&path, self.lcd, 1).ok().map(|s| s.boost(spec.f_or("video_boost", 0.0))).and_then(|mut s| {
                use render::Source;
                s.next(&Values::new()).ok().map(|f| f.0)
            })
        } else {
            render::open_image(&path).ok().map(|im| render::fit(&im, self.lcd, bgc))
        };
        self.bg_cache = Some((key, img.clone()));
        img
    }

    fn render(&mut self, ctx: &egui::Context, spec: &Value, values: &Values) {
        let now = chrono::Local::now();
        let key = format!("{}|{}|{:?}", spec, layout::overlay_key(spec, self.lcd, values, &now), self.lcd);
        if key == self.key && self.tex.is_some() {
            return;
        }
        self.key = key;
        let ground = match self.background_frame(spec) {
            Some(bg) => layout::dimmed(&bg, spec.f_or("bg_dim", 0.0)),
            None => {
                let c = layout::color(spec.get("background").unwrap_or(&Value::Null), (5, 7, 12));
                RgbImage::from_pixel(self.lcd.0, self.lcd.1, image::Rgb([c.0, c.1, c.2]))
            }
        };
        let (overlay, boxes) = layout::render_overlay(self.lcd, spec, values, Some(now), Some(&ground));
        let img = layout::compose(&ground, &overlay, 0.0);
        self.boxes = boxes;
        self.ground = Some(ground);
        match &mut self.tex {
            Some(t) => t.set(egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()), egui::TextureOptions::LINEAR),
            None => self.tex = Some(w::texture(ctx, "lcd_layout", &img)),
        }
    }

    fn auto_track_hex(&self, i: usize, m: &Module, spec: &Value) -> String {
        let accent = layout::color(&m.accent, layout::color(spec.get("accent").unwrap_or(&Value::Null), (0, 209, 255)));
        let mut under = None;
        if let (Some(g), Some(&(x0, y0, x1, y1))) = (&self.ground, self.boxes.get(i)) {
            let (x0, y0) = (x0.max(0) as u32, y0.max(0) as u32);
            let (x1, y1) = ((x1.max(0) as u32).min(g.width()), (y1.max(0) as u32).min(g.height()));
            if x1 > x0 && y1 > y0 {
                let (mut r, mut gg, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = g.get_pixel(x, y);
                        r += p[0] as u64;
                        gg += p[1] as u64;
                        b += p[2] as u64;
                        n += 1;
                    }
                }
                under = Some(((r / n) as u8, (gg / n) as u8, (b / n) as u8));
            }
        }
        crate::effects::to_hex(layout::track_color(accent, under))
    }

    fn hit(&self, x: f64, y: f64) -> i32 {
        let mut best = -1;
        let mut best_area: Option<i64> = None;
        for (i, &(x0, y0, x1, y1)) in self.boxes.iter().enumerate() {
            let (fx0, fy0, fx1, fy1) = (x0 as f64, y0 as f64, x1 as f64, y1 as f64);
            if x1 > x0 && fx0 - 3.0 <= x && x <= fx1 + 3.0 && fy0 - 3.0 <= y && y <= fy1 + 3.0 {
                let area = (x1 - x0) * (y1 - y0);
                if best_area.map(|a| area <= a).unwrap_or(true) {
                    best = i as i32;
                    best_area = Some(area);
                }
            }
        }
        best
    }

    fn snap(&mut self, axis: char, d: f64, edges: [f64; 3], targets: [f64; 3], i: usize) -> f64 {
        let k = if axis == 'x' { 0 } else { 1 };
        let mut cands: Vec<f64> = targets.to_vec();
        for (j, b) in self.boxes.iter().enumerate() {
            if j != i && b.2 > b.0 {
                let (lo, hi) = if k == 0 { (b.0 as f64, b.2 as f64) } else { (b.1 as f64, b.3 as f64) };
                cands.extend([lo, (lo + hi) / 2.0, hi]);
            }
        }
        let mut best: Option<(f64, f64)> = None;
        for e in edges {
            for &t in &cands {
                let off = t - (e + d);
                if off.abs() <= SNAP_PX && best.map(|b| off.abs() < b.0.abs()).unwrap_or(true) {
                    best = Some((off, t));
                }
            }
        }
        match best {
            Some((off, t)) => {
                self.guides.push((axis, t));
                d + off
            }
            None => d,
        }
    }

    fn move_to(&mut self, spec: &Value, i: usize, x: f64, y: f64) {
        self.materialize(spec);
        if let Some(m) = self.mods.as_mut().and_then(|m| m.get_mut(i)) {
            m["x"] = json!(round4(x.clamp(0.0, 1.0)));
            m["y"] = json!(round4(y.clamp(0.0, 1.0)));
        }
    }

    fn canvas(&mut self, ui: &mut Ui, t: &Tokens, spec: &Value, shown: &[Module], height: f32) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        let (lw, lh) = (self.lcd.0 as f32, self.lcd.1 as f32);
        let s = ((rect.width() - 16.0) / lw).min((rect.height() - 16.0) / lh);
        let origin = pos2(rect.left() + (rect.width() - lw * s) / 2.0, rect.top() + (rect.height() - lh * s) / 2.0);
        let to_lcd = |p: egui::Pos2| (((p.x - origin.x) / s) as f64, ((p.y - origin.y) / s) as f64);

        // interaction
        if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
            resp.request_focus();
            if let Some(p) = resp.interact_pointer_pos() {
                let (x, y) = to_lcd(p);
                let i = self.hit(x, y);
                self.current = i;
                if i >= 0 && resp.drag_started() {
                    let m = &shown[i as usize];
                    let b = self.boxes[i as usize];
                    self.drag = Some(Drag { i: i as usize, sx: x, sy: y, mx: m.x, my: m.y, b: (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64) });
                }
            }
        }
        if resp.dragged() {
            if let (Some(d), Some(p)) = (self.drag.as_ref().map(|d| (d.i, d.sx, d.sy, d.mx, d.my, d.b)), resp.interact_pointer_pos()) {
                let (i, sx, sy, mx, my, (x0, y0, x1, y1)) = d;
                let (x, y) = to_lcd(p);
                let (mut dx, mut dy) = (x - sx, y - sy);
                let (lwf, lhf) = (self.lcd.0 as f64, self.lcd.1 as f64);
                self.guides.clear();
                if !ui.input(|i| i.modifiers.alt) {
                    dx = self.snap('x', dx, [x0, (x0 + x1) / 2.0, x1], [0.0, lwf / 2.0, lwf], i);
                    dy = self.snap('y', dy, [y0, (y0 + y1) / 2.0, y1], [0.0, lhf / 2.0, lhf], i);
                }
                self.move_to(spec, i, mx + dx / lwf, my + dy / lhf);
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
            self.guides.clear();
        }
        if resp.hovered() {
            if let Some(p) = resp.hover_pos() {
                let (x, y) = to_lcd(p);
                if self.hit(x, y) >= 0 {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
                }
            }
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if self.current >= 0 && (self.current as usize) < shown.len() {
                // keep the page from scrolling while resizing
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
                if scroll != 0.0 {
                    let k = if scroll > 0.0 { 1.04 } else { 1.0 / 1.04 };
                    let i = self.current as usize;
                    self.materialize(spec);
                    let m = layout::normalize_module(&self.mods.as_ref().unwrap()[i]);
                    let mm = &mut self.mods.as_mut().unwrap()[i];
                    mm["size"] = json!(round4((m.size * k).max(0.01)));
                    if m.kind == "bar" {
                        mm["width"] = json!(round4((m.width * k).max(0.02)));
                    }
                }
            }
        }
        if resp.has_focus() && self.current >= 0 && (self.current as usize) < shown.len() {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: false }));
            let i = self.current as usize;
            let (step, keys) = ui.input(|inp| {
                let step = if inp.modifiers.shift { 10.0 } else { 1.0 };
                let k = |key| inp.key_pressed(key);
                (step, [k(egui::Key::ArrowLeft), k(egui::Key::ArrowRight), k(egui::Key::ArrowUp), k(egui::Key::ArrowDown), k(egui::Key::Delete) || k(egui::Key::Backspace)])
            });
            let (lwf, lhf) = (self.lcd.0 as f64, self.lcd.1 as f64);
            let m = &shown[i];
            let (dx, dy) = match keys {
                [true, ..] => (-step, 0.0),
                [_, true, ..] => (step, 0.0),
                [_, _, true, ..] => (0.0, -step),
                [_, _, _, true, _] => (0.0, step),
                _ => (0.0, 0.0),
            };
            if dx != 0.0 || dy != 0.0 {
                self.move_to(spec, i, m.x + dx / lwf, m.y + dy / lhf);
            }
            if keys[4] {
                self.remove(spec, i);
            }
        }

        // painting
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(8), t.canvas);
        let target = Rect::from_min_size(origin, vec2(lw * s, lh * s));
        if let Some(tex) = &self.tex {
            p.image(tex.id(), target, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        p.rect_stroke(target, CornerRadius::ZERO, Stroke::new(1.0_f32, t.border_strong), StrokeKind::Outside);
        for (i, &(x0, y0, x1, y1)) in self.boxes.iter().enumerate() {
            if x1 <= x0 {
                continue;
            }
            let r = Rect::from_min_max(origin + vec2(x0 as f32 * s, y0 as f32 * s), origin + vec2(x1 as f32 * s, y1 as f32 * s));
            if i as i32 == self.current {
                p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(2.0_f32, t.accent), StrokeKind::Middle);
                if let Some(m) = shown.get(i) {
                    p.circle_filled(origin + vec2(m.x as f32 * lw * s, m.y as f32 * lh * s), 4.0, t.accent);
                }
            } else {
                let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                p.extend(Shape::dashed_line(&c, Stroke::new(1.0_f32, t.boxline), 4.0, 3.0));
            }
        }
        for &(axis, v) in &self.guides {
            let v = v as f32 * s;
            let pts = if axis == 'x' { [origin + vec2(v, 0.0), origin + vec2(v, lh * s)] } else { [origin + vec2(0.0, v), origin + vec2(lw * s, v)] };
            p.extend(Shape::dashed_line(&pts, Stroke::new(1.0_f32, t.guide), 4.0, 3.0));
        }
    }

    fn remove(&mut self, spec: &Value, i: usize) {
        self.materialize(spec);
        let mods = self.mods.as_mut().unwrap();
        if i < mods.len() {
            mods.remove(i);
        }
        self.current = (i as i32).min(mods.len() as i32 - 1);
    }

    /// Draws the editor; `spec` is the page's whole current spec (with this editor's fields).
    pub fn ui(&mut self, ui: &mut Ui, t: &Tokens, spec: &Value, values: &Values) {
        if self.drag.is_none() {
            self.render(ui.ctx(), spec, values);
        }
        let shown = layout::modules_for(self.lcd, spec);
        if self.current >= shown.len() as i32 {
            self.current = shown.len() as i32 - 1;
        }
        let total = ui.available_width();
        if total < 760.0 {
            // too narrow for side by side: canvas on top, properties below
            let side = total.min(480.0);
            self.canvas(ui, t, spec, &shown, side);
            w::muted(ui, t, "Drag to move · scroll to resize · arrows nudge (Shift ×10) · Alt turns off snapping");
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.set_width(total);
                self.side(ui, t, spec, &shown);
            });
        } else {
            let right_w = (total * 0.45).max(400.0);
            let left_w = total - right_w - 12.0;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(left_w);
                    self.canvas(ui, t, spec, &shown, left_w.min(560.0));
                    w::muted(ui, t, "Drag to move · scroll to resize · arrows nudge (Shift ×10) · Alt turns off snapping");
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_width(right_w);
                    self.side(ui, t, spec, &shown);
                });
            });
        }
        // re-render straight away after an edit made this frame
        if self.drag.is_some() {
            let spec2 = self.merged(spec);
            self.render(ui.ctx(), &spec2, values);
        }
    }

    fn merged(&self, spec: &Value) -> Value {
        let mut s = spec.clone();
        for (k, v) in self.fields().as_object().unwrap() {
            s[k] = v.clone();
        }
        s
    }

    fn side(&mut self, ui: &mut Ui, t: &Tokens, spec: &Value, shown: &[Module]) {
        w::form_row(ui, t, "Background", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.bg_path).hint_text("Solid colour (no file)").desired_width(ui.available_width() - 170.0));
            if ui.add_enabled(!picking("bg"), egui::Button::new("Browse…")).clicked() {
                pick_file("bg", "Background", &[("Images, GIFs and videos", &["png", "jpg", "jpeg", "webp", "bmp", "gif", "mp4", "mkv", "webm", "mov", "avi", "m4v"])]);
            }
            if let Some(p) = picked_file(ui, "bg") {
                self.bg_path = p;
                self.bg_cache = None;
            }
            if ui.button("Clear").clicked() {
                self.bg_path.clear();
            }
        });
        if PICK_NOTE.lock().unwrap().is_some() {
            w::form_row(ui, t, "", |ui| pick_note(ui, t));
        }
        w::form_row(ui, t, "Darken it", |ui| {
            w::slider(ui, &mut self.bg_dim, 0, 80, "%");
        });
        w::form_row(ui, t, "Font", |ui| {
            let mut items = w::pairs(crate::draw::FONT_FAMILIES);
            if !items.iter().any(|(k, _)| *k == self.font) {
                items.push((self.font.clone(), self.font.clone()));
            }
            w::combo(ui, "layout_font", &mut self.font, &items, 220.0);
        });
        ui.add_space(6.0);

        // module list
        egui::Frame::new().fill(t.input).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(4)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().drag_to_scroll(false).id_salt("mods").max_height(150.0).min_scrolled_height(150.0).auto_shrink([false, false]).show(ui, |ui| {
                let row_w = ui.available_width();
                for (i, m) in shown.iter().enumerate() {
                    if w::list_row(ui, t, self.current == i as i32, &module_title(m), row_w, 28.0).clicked() {
                        self.current = i as i32;
                    }
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.menu_button("Add…", |ui| {
                for (k, name) in layout::MODULE_TYPES {
                    if ui.button(*name).clicked() {
                        self.materialize(spec);
                        let mut m = layout::new_module(k);
                        m["x"] = json!(0.5);
                        m["y"] = json!(0.5);
                        m["anchor"] = json!("mm");
                        let mods = self.mods.as_mut().unwrap();
                        mods.push(m);
                        self.current = mods.len() as i32 - 1;
                        ui.close_menu();
                    }
                }
            });
            let cur = self.current;
            if ui.add_enabled(cur >= 0, egui::Button::new("Duplicate")).clicked() {
                self.materialize(spec);
                let mods = self.mods.as_mut().unwrap();
                if let Some(src) = mods.get(cur as usize).cloned() {
                    let n = layout::normalize_module(&src);
                    let mut m = src;
                    m["x"] = json!(n.x + 0.03);
                    m["y"] = json!(n.y + 0.03);
                    mods.push(m);
                    self.current = mods.len() as i32 - 1;
                }
            }
            if ui.add_enabled(cur >= 0, egui::Button::new("Remove")).clicked() {
                self.remove(spec, cur as usize);
            }
            for (label, d) in [("Bring forward", 1i32), ("Send back", -1)] {
                if ui.add_enabled(cur >= 0, egui::Button::new(label)).clicked() {
                    self.materialize(spec);
                    let mods = self.mods.as_mut().unwrap();
                    let j = cur + d;
                    if cur >= 0 && (cur as usize) < mods.len() && j >= 0 && (j as usize) < mods.len() {
                        mods.swap(cur as usize, j as usize);
                        self.current = j;
                    }
                }
            }
            ui.menu_button("Start from…", |ui| {
                for (key, name, mods) in layout::presets() {
                    if ui.button(name).clicked() {
                        let _ = key;
                        self.mods = mods;
                        self.current = 0;
                        ui.close_menu();
                    }
                }
            });
        });
        ui.add_space(8.0);
        let i = self.current;
        if i < 0 || i as usize >= shown.len() {
            w::muted(ui, t, "Pick a module on the screen or in the list to change it.");
            return;
        }
        let i = i as usize;
        let m = shown[i].clone();
        let (lw, lh) = (self.lcd.0 as f64, self.lcd.1 as f64);
        let kind = m.kind.clone();
        let sensor = matches!(kind.as_str(), "gauge" | "value" | "bar");
        let texty = kind != "line" && !(kind == "clock" && m.style == "analog");

        w::form_row(ui, t, "Type", |ui| {
            let mut k = kind.clone();
            if w::combo(ui, "mod_type", &mut k, &w::pairs(layout::MODULE_TYPES), 200.0) {
                self.materialize(spec);
                let old = self.mods.as_ref().unwrap()[i].clone();
                let mut new = layout::new_module(&k);
                for key in ["x", "y", "anchor", "metric", "color", "label_color", "accent", "shadow", "shadow_color"] {
                    if let Some(v) = old.get(key) {
                        new[key] = v.clone();
                    }
                }
                self.mods.as_mut().unwrap()[i] = new;
            }
        });
        w::form_row(ui, t, "Style", |ui| {
            let mut st = m.style.clone();
            if w::combo(ui, "mod_style", &mut st, &w::pairs(layout::styles(&kind)), 200.0) {
                self.set(spec, "style", json!(st));
            }
        });
        if sensor {
            if self.metric_for != i as i32 {
                self.metric_text = m.metric.clone();
                self.metric_for = i as i32;
            }
            w::form_row(ui, t, "Sensor", |ui| {
                let shown_label = metric_info(&m.metric).map(|(l, u)| format!("{l} ({u})")).unwrap_or_else(|| m.metric.clone());
                egui::ComboBox::from_id_salt("mod_metric").width(220.0).selected_text(shown_label).show_ui(ui, |ui| {
                    for (k, l, u) in METRICS {
                        if ui.selectable_label(m.metric == *k, format!("{l} ({u})")).clicked() {
                            self.set(spec, "metric", json!(k));
                            self.metric_text = k.to_string();
                        }
                    }
                });
                let r = ui.add(egui::TextEdit::singleline(&mut self.metric_text).desired_width(140.0).hint_text("hwmon:…"));
                if r.lost_focus() && !self.metric_text.trim().is_empty() && self.metric_text.trim() != m.metric {
                    let v = self.metric_text.trim().to_string();
                    self.set(spec, "metric", json!(v));
                }
            });
        }
        w::form_row(ui, t, "Position", |ui| {
            let (mut x, mut y) = (layout::py_round(m.x * lw), layout::py_round(m.y * lh));
            ui.label("X");
            if ui.add(egui::DragValue::new(&mut x).range(-480..=2400).suffix(" px")).changed() {
                self.set(spec, "x", json!(x as f64 / lw));
            }
            ui.label("Y");
            if ui.add(egui::DragValue::new(&mut y).range(-480..=2400).suffix(" px")).changed() {
                self.set(spec, "y", json!(y as f64 / lh));
            }
            let mut a = m.anchor.clone();
            let items: Vec<(String, String)> = layout::ANCHORS.iter().map(|a| (a.to_string(), anchor_label(a))).collect();
            if w::combo(ui, "mod_anchor", &mut a, &items, 120.0) {
                // keep the module where it is on screen; only the reference point moves
                if let Some(&b) = self.boxes.get(i) {
                    self.materialize(spec);
                    let mut raw = self.mods.as_ref().unwrap()[i].clone();
                    raw["anchor"] = json!(a);
                    let nm = layout::normalize_module(&raw);
                    let (ax, ay) = layout::anchor_point(&nm, (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64), self.lcd);
                    let mm = &mut self.mods.as_mut().unwrap()[i];
                    mm["anchor"] = json!(nm.anchor);
                    mm["x"] = json!(round4(ax));
                    mm["y"] = json!(round4(ay));
                } else {
                    self.set(spec, "anchor", json!(a));
                }
            }
        });
        w::form_row(ui, t, "Size", |ui| {
            let mut size = layout::py_round(m.size * lh);
            if ui.add(egui::DragValue::new(&mut size).range(3..=2000).suffix(" px")).changed() {
                self.set(spec, "size", json!(size as f64 / lh));
            }
            if kind == "bar" {
                ui.label("Length");
                let mut wd = layout::py_round(m.width * lw);
                if ui.add(egui::DragValue::new(&mut wd).range(5..=2000).suffix(" px")).changed() {
                    self.set(spec, "width", json!(wd as f64 / lw));
                }
            }
            if kind == "gauge" {
                ui.label("Ring");
                let mut ring = m.ring.map(|r| layout::py_round(r * m.size * lh)).unwrap_or(0);
                let r = ui
                    .add(egui::DragValue::new(&mut ring).range(0..=300).custom_formatter(|v, _| if v <= 0.0 { "Auto".into() } else { format!("{v:.0} px") }))
                    .on_hover_text("Thickness of the gauge ring (Auto follows the style)");
                if r.changed() {
                    let diameter = (m.size * lh).max(1.0);
                    self.set(spec, "ring", if ring <= 0 { Value::Null } else { json!(round4(ring as f64 / diameter)) });
                }
            }
        });
        if sensor {
            w::form_row(ui, t, "Label", |ui| {
                let mut l = m.label.clone();
                if ui.add(egui::TextEdit::singleline(&mut l).hint_text("Sensor's own name").desired_width(220.0)).changed() {
                    self.set(spec, "label", json!(l));
                }
            });
        }
        if sensor && m.show_label {
            w::form_row(ui, t, "Label text", |ui| {
                let mut pct = (m.label_scale * 100.0).round() as i64;
                if ui.add(egui::DragValue::new(&mut pct).range(20..=400).suffix(" %")).on_hover_text("Label size, against the style's own").changed() {
                    self.set(spec, "label_scale", json!(pct as f64 / 100.0));
                }
                let style_bold = match kind.as_str() {
                    "gauge" => true,
                    "value" => m.style == "inline",
                    _ => m.bold,
                };
                let mut b = m.label_bold.unwrap_or(style_bold);
                if ui.checkbox(&mut b, "Bold").changed() {
                    self.set(spec, "label_bold", json!(b));
                }
                let mut it = m.label_italic.unwrap_or(m.italic);
                if ui.checkbox(&mut it, "Italic").changed() {
                    self.set(spec, "label_italic", json!(it));
                }
                let mut items: Vec<(String, String)> = vec![("".into(), "Same font".into())];
                items.extend(crate::draw::FONT_FAMILIES.iter().map(|(k, n)| (if k.is_empty() { "sans".to_string() } else { k.to_string() }, n.to_string())));
                let mut f = m.label_font.clone();
                if !items.iter().any(|(k, _)| *k == f) {
                    items.push((f.clone(), f.clone()));
                }
                if w::combo(ui, "mod_label_font", &mut f, &items, 160.0) {
                    self.set(spec, "label_font", json!(f));
                }
            });
        }
        // only these draw the unit apart from the value
        if m.show_unit && (kind == "gauge" || (kind == "value" && m.style == "inline")) {
            w::form_row(ui, t, "Unit size", |ui| {
                let mut pct = (m.unit_scale * 100.0).round() as i64;
                if ui.add(egui::DragValue::new(&mut pct).range(20..=400).suffix(" %")).changed() {
                    self.set(spec, "unit_scale", json!(pct as f64 / 100.0));
                }
            });
        }
        if texty {
            w::form_row(ui, t, "Font", |ui| {
                let mut items: Vec<(String, String)> = vec![("".into(), "Same as the layout".into())];
                items.extend(crate::draw::FONT_FAMILIES.iter().map(|(k, n)| (if k.is_empty() { "sans".to_string() } else { k.to_string() }, n.to_string())));
                let mut f = m.font.clone();
                if !items.iter().any(|(k, _)| *k == f) {
                    items.push((f.clone(), f.clone()));
                }
                if w::combo(ui, "mod_font", &mut f, &items, 220.0) {
                    self.set(spec, "font", json!(f));
                }
            });
        }
        if kind == "text" {
            w::form_row(ui, t, "Text", |ui| {
                let mut tx = m.text.replace('\n', "\\n");
                if ui.add(egui::TextEdit::singleline(&mut tx).desired_width(260.0)).changed() {
                    self.set(spec, "text", json!(tx.replace("\\n", "\n")));
                }
            });
        }
        if kind == "clock" && m.style == "digital" {
            w::form_row(ui, t, "Format", |ui| {
                let mut f = m.format.clone();
                let r = ui.add(egui::TextEdit::singleline(&mut f).desired_width(120.0));
                if r.changed() {
                    self.set(spec, "format", json!(f));
                }
                egui::ComboBox::from_id_salt("mod_format").width(30.0).selected_text("").show_ui(ui, |ui| {
                    for cf in CLOCK_FORMATS {
                        if ui.selectable_label(m.format == cf, cf).clicked() {
                            self.set(spec, "format", json!(cf));
                        }
                    }
                });
            });
        }
        w::form_row(ui, t, "Show", |ui| {
            for (key, label, val, on) in [
                ("show_label", "Label", m.show_label, sensor),
                ("show_unit", "Unit", m.show_unit, sensor),
                ("uppercase", "Capitals", m.uppercase, sensor),
                ("bold", "Bold", m.bold, texty),
                ("italic", "Italic", m.italic, texty),
                ("round_ends", "Round ends", m.round_ends, kind == "gauge"),
            ] {
                let mut v = val;
                if ui.add_enabled(on, egui::Checkbox::new(&mut v, label)).changed() {
                    self.set(spec, key, json!(v));
                }
            }
        });
        let screen_accent = spec.s_or("accent", "#00d1ff").to_string();
        w::form_row(ui, t, "Colours", |ui| {
            ui.label("Text");
            let mut c = hex_of(&m.color, (255, 255, 255));
            ui.add_enabled_ui(kind != "line", |ui| {
                if w::color_button(ui, &mut c) {
                    self.set(spec, "color", json!(c));
                }
            });
            ui.label("Label");
            let mut lc = hex_of(&m.label_color, (0xaa, 0xb4, 0xc3));
            ui.add_enabled_ui(sensor, |ui| {
                if w::color_button(ui, &mut lc) {
                    self.set(spec, "label_color", json!(lc));
                }
            });
            ui.label("Accent");
            let mut ac = if m.accent.is_null() { screen_accent.clone() } else { hex_of(&m.accent, (0, 209, 255)) };
            if w::color_button(ui, &mut ac) {
                self.set(spec, "accent", json!(ac));
            }
        });
        w::form_row(ui, t, "", |ui| {
            let mut auto = m.accent.is_null();
            if ui.checkbox(&mut auto, "Use screen accent").changed() {
                self.set(spec, "accent", if auto { Value::Null } else { json!(screen_accent) });
            }
        });
        if kind == "gauge" || kind == "bar" {
            w::form_row(ui, t, "Track", |ui| {
                let auto = !config::truthy(Some(&m.track));
                let mut tc = if auto { self.auto_track_hex(i, &m, spec) } else { hex_of(&m.track, (0x28, 0x30, 0x38)) };
                if w::color_button(ui, &mut tc) {
                    self.set(spec, "track", json!(tc));
                }
                let mut a = auto;
                if ui.checkbox(&mut a, "Automatic (follows the background)").changed() {
                    self.set(spec, "track", if a { Value::Null } else { json!(tc) });
                }
            });
        }
        w::form_row(ui, t, "Outline", |ui| {
            ui.add_enabled_ui(kind != "line", |ui| {
                let mut sh = m.shadow;
                if ui.checkbox(&mut sh, "Dark outline for busy backgrounds").changed() {
                    self.set(spec, "shadow", json!(sh));
                }
                let mut sc = hex_of(&m.shadow_color, (0, 0, 0));
                if w::color_button(ui, &mut sc) {
                    self.set(spec, "shadow_color", json!(sc));
                }
            });
        });
        if sensor {
            w::form_row(ui, t, "Warn above", |ui| {
                let mut wv = m.warn_above.map(|v| v as i64).unwrap_or(-1);
                if ui.add(egui::DragValue::new(&mut wv).range(-1..=10000).custom_formatter(|v, _| if v < 0.0 { "Off".into() } else { format!("{v:.0}") })).changed() {
                    self.set(spec, "warn_above", if wv < 0 { Value::Null } else { json!(wv) });
                }
                let mut wc = hex_of(&m.warn_color, (255, 80, 80));
                if w::color_button(ui, &mut wc) {
                    self.set(spec, "warn_color", json!(wc));
                }
            });
        }
        ui.add_space(6.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button("Reset to classic layout").clicked() {
                self.mods = None;
                self.current = 0;
            }
        });
    }
}

// ---------------------------------------------------------------------------
pub struct Screens {
    row: usize,
    loaded: Option<(String, u64)>,
    mode: String,
    path: String,
    text: String,
    metrics: Vec<String>,
    accent: String,
    background: String,
    brightness: i64,
    video_boost: i64,
    rotation: i64,
    fps: i64,
    editor: LayoutEditor,
    preview: Option<egui::TextureHandle>,
    preview_key: String,
    preview_err: Option<String>,
}

impl Default for Screens {
    fn default() -> Self {
        Screens {
            row: 0,
            loaded: None,
            mode: "sensors".into(),
            path: String::new(),
            text: String::new(),
            metrics: vec![],
            accent: "#00d1ff".into(),
            background: "#05070c".into(),
            brightness: 80,
            video_boost: 0,
            rotation: 0,
            fps: 24,
            editor: LayoutEditor::default(),
            preview: None,
            preview_key: String::new(),
            preview_err: None,
        }
    }
}

impl Screens {
    fn spec(&self) -> Value {
        let mut metrics: Vec<&str> = METRICS.iter().map(|m| m.0).filter(|k| self.metrics.iter().any(|x| x == k)).collect();
        if metrics.is_empty() {
            metrics.push("cpu_temp");
        }
        let mut s = json!({
            "mode": self.mode, "path": self.path, "text": self.text, "metrics": metrics,
            "accent": self.accent, "background": self.background, "brightness": self.brightness, "video_boost": self.video_boost,
            "rotation": self.rotation, "fps": self.fps,
        });
        for (k, v) in self.editor.fields().as_object().unwrap() {
            s[k] = v.clone();
        }
        s
    }

    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared, t: &Tokens) {
        let lcds: Vec<Value> = sh.devices().into_iter().filter(|d| d.s("type") == Some("lcd")).collect();
        let labels: Vec<String> = lcds.iter().map(|d| d.s_or("display", "?").to_string()).collect();
        self.row = self.row.min(lcds.len().saturating_sub(1));
        let d = lcds.get(self.row).cloned();
        let native = d.as_ref().map(|d| (d.f_or("width", 480.0) as u32, d.f_or("height", 480.0) as u32));
        if let Some(d) = &d {
            let id = d.s_or("id", "").to_string();
            if self.loaded.as_ref() != Some(&(id.clone(), sh.config_gen)) {
                let s = config::screen_for(&sh.cfg, &id);
                self.mode = s.s_or("mode", "sensors").to_string();
                self.path = s.s_or("path", "").to_string();
                self.text = s.s_or("text", "").to_string();
                self.metrics = s.get("metrics").and_then(|m| m.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                self.accent = s.s_or("accent", "#00d1ff").to_string();
                self.background = s.s_or("background", "#05070c").to_string();
                self.brightness = s.f_or("brightness", 80.0) as i64;
                self.video_boost = s.f_or("video_boost", 0.0) as i64;
                self.rotation = s.f("rotation").unwrap_or(d.f_or("rotation", 0.0)) as i64;
                self.fps = s.f_or("fps", 24.0) as i64;
                self.editor.load(&s, render::logical_size(native.unwrap(), self.rotation));
                self.loaded = Some((id, sh.config_gen));
            }
        }
        let values = values_of(&sh.values);
        ui.horizontal_top(|ui| {
            let mut labels = labels.clone();
            if labels.is_empty() {
                labels.push("No LCD connected".into());
            }
            target_list(ui, t, &labels, &mut self.row);
            ui.vertical(|ui| {
                if d.is_none() {
                    w::card(ui, t, |ui| {
                        w::muted(ui, t, "No LCD connected. The HydroShift II and other Lian Li LCDs show up here.");
                    });
                    return;
                }
                let m = self.mode.clone();
                let file_mode = matches!(m.as_str(), "image" | "gif" | "video");
                let classic = self.editor.is_classic() || self.editor.dragging();
                w::card(ui, t, |ui| {
                    w::card_title(ui, t, "Content");
                    ui.add_space(6.0);
                    w::form_row(ui, t, "Show", |ui| {
                        w::combo(ui, "scr_mode", &mut self.mode, &w::pairs(render::MODES), 220.0);
                    });
                    if file_mode {
                        w::form_row(ui, t, "File", |ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(ui.available_width() - 90.0));
                            if ui.add_enabled(!picking("media"), egui::Button::new("Browse…")).clicked() {
                                let filters: &[(&str, &[&str])] = match m.as_str() {
                                    "image" => &[("Images", &["png", "jpg", "jpeg", "webp", "bmp"])],
                                    "gif" => &[("GIF", &["gif"])],
                                    _ => &[("Video", &["mp4", "mkv", "webm", "mov", "avi"])],
                                };
                                pick_file("media", "Choose file", filters);
                            }
                            if let Some(p) = picked_file(ui, "media") {
                                self.path = p;
                            }
                        });
                        if PICK_NOTE.lock().unwrap().is_some() {
                            w::form_row(ui, t, "", |ui| pick_note(ui, t));
                        }
                    }
                    if m == "text" {
                        w::form_row(ui, t, "Text", |ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.text).desired_width(ui.available_width()));
                        });
                    }
                    if m == "sensors" && classic {
                        w::form_row(ui, t, "Sensors", |ui| {
                            ui.vertical(|ui| {
                                w::muted(ui, t, "Classic layout: the first one ticked is the big gauge.");
                                egui::ScrollArea::vertical().drag_to_scroll(false).id_salt("scr_metrics").max_height(130.0).show(ui, |ui| {
                                    for (k, l, u) in METRICS {
                                        let mut on = self.metrics.iter().any(|x| x == k);
                                        if ui.checkbox(&mut on, format!("{l} ({u})")).changed() {
                                            if on {
                                                self.metrics.push(k.to_string());
                                            } else {
                                                self.metrics.retain(|x| x != k);
                                            }
                                        }
                                    }
                                });
                            });
                        });
                    }
                    w::form_row(ui, t, "Colours", |ui| {
                        ui.label("Accent");
                        w::color_button(ui, &mut self.accent);
                        ui.label("Background");
                        w::color_button(ui, &mut self.background);
                    });
                    w::form_row(ui, t, "Brightness", |ui| {
                        w::slider(ui, &mut self.brightness, 0, 100, "%");
                    });
                    w::form_row(ui, t, "Rotation", |ui| {
                        let items: Vec<(String, String)> = [0, 90, 180, 270].iter().map(|r| (r.to_string(), format!("{r}°"))).collect();
                        let mut r = self.rotation.to_string();
                        if w::combo(ui, "scr_rot", &mut r, &items, 100.0) {
                            self.rotation = r.parse().unwrap_or(0);
                        }
                    });
                    if m == "video" || (m == "sensors" && self.editor.background_is_video()) {
                        w::form_row(ui, t, "Video FPS", |ui| {
                            ui.add(egui::DragValue::new(&mut self.fps).range(1..=60));
                        });
                        w::form_row(ui, t, "Video brightness", |ui| {
                            w::slider(ui, &mut self.video_boost, 0, 100, "%");
                        });
                    }
                });
                ui.add_space(12.0);
                let size = render::logical_size(native.unwrap(), self.rotation);
                w::card(ui, t, |ui| {
                    w::card_title(ui, t, if m == "sensors" { "Layout" } else { "Preview" });
                    ui.add_space(6.0);
                    if m == "sensors" {
                        self.editor.set_lcd(size);
                        let spec = self.spec();
                        self.editor.ui(ui, t, &spec, &values);
                    } else {
                        self.preview_ui(ui, t, size, &values);
                    }
                });
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if w::primary_button(ui, t, "Apply").clicked() {
                        if let Some(d) = &d {
                            let id = d.s_or("id", "").to_string();
                            config::child(&mut sh.cfg, "screens")[&id] = self.spec();
                            sh.push_config();
                        }
                    }
                });
            });
        });
    }

    fn preview_ui(&mut self, ui: &mut Ui, t: &Tokens, size: (u32, u32), values: &Values) {
        let spec = self.spec();
        if self.mode == "video" {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| w::muted(ui, t, "Video plays on the device"));
            ui.add_space(40.0);
            return;
        }
        let clock = if self.mode == "clock" { chrono::Local::now().format("%H%M%S").to_string() } else { String::new() };
        let key = format!("{spec}|{size:?}|{clock}");
        if key != self.preview_key {
            self.preview_key = key;
            match render::make_source(&spec, size).and_then(|mut s| s.next(values)) {
                Ok((img, _)) => {
                    self.preview_err = None;
                    match &mut self.preview {
                        Some(tx) => tx.set(egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()), egui::TextureOptions::LINEAR),
                        None => self.preview = Some(w::texture(ui.ctx(), "lcd_preview", &img)),
                    }
                }
                Err(e) => self.preview_err = Some(format!("Cannot render: {e}")),
            }
        }
        if let Some(e) = &self.preview_err {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| w::muted(ui, t, e.clone()));
            ui.add_space(40.0);
            return;
        }
        if let Some(tx) = &self.preview {
            let h = 260.0f32;
            let ar = size.0 as f32 / size.1 as f32;
            let sz = if ar >= 1.0 { vec2(h * ar, h) } else { vec2(h * ar, h) };
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new((tx.id(), sz)).corner_radius(CornerRadius::same(6)));
            });
        }
        if self.mode == "clock" {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}

fn target_list(ui: &mut Ui, t: &Tokens, labels: &[String], current: &mut usize) {
    super::pages::target_list(ui, t, "lcd_targets", labels, current, 260.0);
}
