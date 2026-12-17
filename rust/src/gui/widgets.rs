//! Custom widgets: cards, stat tiles, colour buttons, the fan curve editor,
//! the LED and MC-3 previews (gui/widgets.py).

use super::theme::Tokens;
use crate::devices::thermalright as tr;
use crate::effects;
use crate::sensors::Readings;
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Margin, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui,
};
use serde_json::Value;
use std::time::Instant;

pub fn c32((r, g, b): (u8, u8, u8)) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn parse_hex(s: &str) -> Color32 {
    c32(effects::parse_hex(s).unwrap_or((255, 255, 255)))
}

pub fn to_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

pub fn h1(ui: &mut Ui, t: &Tokens, text: &str) {
    ui.label(RichText::new(text).size(22.0).strong().color(t.text_strong));
}

pub fn muted(ui: &mut Ui, t: &Tokens, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text.into()).color(t.muted)).wrap())
}

pub fn colored(ui: &mut Ui, color: Color32, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text.into()).color(color)).wrap())
}

pub fn card_title(ui: &mut Ui, t: &Tokens, text: &str) {
    ui.label(RichText::new(text).size(15.0).strong().color(t.text_strong));
}

/// One row of a Qt-style list: selection background with accent text.
pub fn list_row(ui: &mut Ui, t: &Tokens, selected: bool, label: &str, width: f32, height: f32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let fill = if selected { t.selection } else if r.hovered() { t.button_hover } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let fg = if selected { t.accent } else { t.text };
    ui.painter().text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), fg);
    r
}

/// A rounded panel, like the Qt app's cards.
pub fn card<R>(ui: &mut Ui, t: &Tokens, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn stat_tile(ui: &mut Ui, t: &Tokens, label: &str, value: Option<f64>, unit: &str, width: f32) {
    egui::Frame::new()
        .fill(t.card)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(width - 28.0);
            ui.vertical(|ui| {
            ui.label(RichText::new(label.to_uppercase()).size(11.0).strong().color(t.muted));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let v = value.map(|v| format!("{v:.0}")).unwrap_or_else(|| "--".into());
                ui.label(RichText::new(v).size(30.0).strong().color(t.text_strong));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Max), |ui| {
                    ui.label(RichText::new(unit).size(14.0).color(t.accent));
                });
            });
            });
        });
}

pub fn primary_button(ui: &mut Ui, t: &Tokens, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).strong().color(t.on_accent))
            .fill(t.accent_button)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8)),
    )
}

pub fn button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(text).corner_radius(CornerRadius::same(8)))
}

/// A colour swatch that opens egui's colour picker. Returns true when the colour changed.
/// Preset colours shown in every colour picker.
pub const PICKER_SWATCHES: [&str; 16] = [
    "#ff0000", "#ff6e00", "#ffc800", "#ffff00", "#00ff00", "#00ff9c", "#00ffff", "#0096ff",
    "#0028ff", "#7800ff", "#d600ff", "#ff00a0", "#ffffff", "#ffd8a8", "#808080", "#000000",
];

/// A colour button whose popup has preset swatches, a hex field and a picker.
/// Returns true when the colour changed.
pub fn color_button(ui: &mut Ui, hex: &mut String) -> bool {
    let current = effects::parse_hex(hex).map(|(r, g, b)| Color32::from_rgb(r, g, b)).unwrap_or(Color32::WHITE);
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 26.0), Sense::click());
    let border = if resp.hovered() { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_stroke.color };
    ui.painter().rect(rect, CornerRadius::same(4), current, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let popup_id = resp.id.with("colour_popup");
    let text_id = resp.id.with("colour_hex");
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
        ui.data_mut(|d| d.insert_temp(text_id, to_hex([current.r(), current.g(), current.b()])));
    }
    let mut changed = None;
    egui::popup::popup_below_widget(ui, popup_id, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_width(264.0);
        // preset swatches, two rows of eight
        egui::Grid::new(popup_id.with("swatches")).spacing(vec2(6.0, 6.0)).show(ui, |ui| {
            for (n, sw) in PICKER_SWATCHES.iter().enumerate() {
                let c = parse_hex(sw);
                let (r, sr) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                let selected = c == current;
                let ring = if selected || sr.hovered() { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_stroke.color };
                ui.painter().rect(r, CornerRadius::same(4), c, Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, ring), egui::StrokeKind::Inside);
                if sr.on_hover_text(*sw).clicked() {
                    changed = Some(c);
                }
                if n % 8 == 7 {
                    ui.end_row();
                }
            }
        });
        ui.add_space(8.0);
        // hex field
        ui.horizontal(|ui| {
            ui.label("Hex");
            let mut text = ui.data(|d| d.get_temp::<String>(text_id)).unwrap_or_else(|| to_hex([current.r(), current.g(), current.b()]));
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(90.0).font(egui::TextStyle::Monospace));
            if r.changed() {
                let t = text.trim();
                let t = if t.starts_with('#') { t.to_string() } else { format!("#{t}") };
                if t.len() == 7 {
                    if let Some((rr, gg, bb)) = effects::parse_hex(&t) {
                        changed = Some(Color32::from_rgb(rr, gg, bb));
                    }
                }
            }
            if !r.has_focus() && changed.is_none() {
                text = to_hex([current.r(), current.g(), current.b()]);
            }
            ui.data_mut(|d| d.insert_temp(text_id, text));
        });
        ui.add_space(8.0);
        let mut c = changed.unwrap_or(current);
        if egui::widgets::color_picker::color_picker_color32(ui, &mut c, egui::widgets::color_picker::Alpha::Opaque) && c != current {
            changed = Some(c);
            ui.data_mut(|d| d.insert_temp(text_id, to_hex([c.r(), c.g(), c.b()])));
        }
    });
    match changed {
        Some(c) if c != current => {
            *hex = to_hex([c.r(), c.g(), c.b()]);
            true
        }
        _ => false,
    }
}

/// A round preset-colour button.
pub fn swatch(ui: &mut Ui, t: &Tokens, hex: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let ring = if resp.hovered() { t.accent } else { t.swatch_border };
    ui.painter().circle(rect.center(), 11.0, parse_hex(hex), Stroke::new(1.5_f32, ring));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small on/off switch. Returns true when clicked (and enabled).
pub fn toggle(ui: &mut Ui, t: &Tokens, on: &mut bool, enabled: bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 22.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let r = rect.shrink(1.0);
    let (track, knob) = if !enabled {
        (t.border, t.disabled)
    } else {
        (if *on { t.accent_button } else { t.border_strong }, t.handle)
    };
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same((r.height() / 2.0) as u8), track);
    let d = r.height() - 6.0;
    let x = if *on { r.right() - 3.0 - d } else { r.left() + 3.0 };
    p.circle_filled(pos2(x + d / 2.0, r.center().y), d / 2.0, knob);
    resp
}

/// A labelled slider with its value after it ("80%").
pub fn slider(ui: &mut Ui, v: &mut i64, lo: i64, hi: i64, suffix: &str) -> Response {
    ui.add(egui::Slider::new(v, lo..=hi).suffix(suffix))
}

/// Combo box over (key, label) pairs; returns true when the choice changed.
pub fn combo(ui: &mut Ui, id: impl std::hash::Hash, current: &mut String, items: &[(String, String)], width: f32) -> bool {
    let shown = items.iter().find(|(k, _)| k == current).map(|(_, l)| l.clone()).unwrap_or_else(|| current.clone());
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).width(width).selected_text(shown).show_ui(ui, |ui| {
        for (k, l) in items {
            if ui.selectable_label(current == k, l).clicked() && current != k {
                *current = k.clone();
                changed = true;
            }
        }
    });
    changed
}

pub fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A label column + field row, like QFormLayout.
pub fn form_row(ui: &mut Ui, t: &Tokens, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(120.0, 20.0), Sense::hover());
        ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(13.0), t.text);
        add(ui);
    });
}

pub fn texture(ctx: &egui::Context, name: &str, img: &image::RgbImage) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw());
    ctx.load_texture(name, ci, egui::TextureOptions::LINEAR)
}

pub fn readings(values: &Value) -> Readings {
    values
        .as_object()
        .map(|m| m.iter().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f))).collect())
        .unwrap_or_default()
}

pub fn lerp_color(a: Color32, b: Color32, k: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

// --- fan curve editor ------------------------------------------------------------

pub const T_MIN: f64 = 20.0;
pub const T_MAX: f64 = 100.0;

/// Drag points to edit a temperature -> duty curve. Click a point to select
/// it, double-click empty space to add one, right-click a point to remove it.
pub struct CurveEditor {
    pub points: Vec<[f64; 2]>,
    pub current: Option<f64>,
    pub rpm_range: Option<(i64, i64)>,
    pub fixed: Option<f64>,
    pub selected: i32,
    drag: Option<usize>,
    moved: bool,
}

#[derive(Default)]
pub struct CurveEvents {
    pub changed: bool,
    pub selected: bool,
}

fn sort_pts(p: &mut [[f64; 2]]) {
    p.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
}

impl Default for CurveEditor {
    fn default() -> Self {
        CurveEditor { points: vec![[30.0, 30.0], [60.0, 60.0], [80.0, 100.0]], current: None, rpm_range: None, fixed: None, selected: -1, drag: None, moved: false }
    }
}

impl CurveEditor {
    pub fn set_points(&mut self, pts: Vec<[f64; 2]>) {
        self.points = if pts.is_empty() { vec![[30.0, 30.0], [80.0, 100.0]] } else { pts };
        sort_pts(&mut self.points);
        self.selected = -1;
        self.drag = None;
    }

    pub fn set_fixed(&mut self, pct: Option<f64>) {
        self.fixed = pct;
        if pct.is_some() {
            self.selected = -1;
        }
    }

    /// Move point i (from the number fields), keeping it selected.
    pub fn set_point(&mut self, i: usize, t: f64, d: f64) {
        if i >= self.points.len() {
            return;
        }
        let p = [t.clamp(T_MIN, T_MAX), d.clamp(0.0, 100.0)];
        self.points[i] = p;
        self.resort(p);
    }

    fn resort(&mut self, p: [f64; 2]) -> usize {
        sort_pts(&mut self.points);
        let k = self.points.iter().position(|q| *q == p).unwrap_or(0);
        self.selected = k as i32;
        k
    }

    fn area(&self, r: Rect) -> Rect {
        let right = if self.rpm_range.is_some() { 64.0 } else { 16.0 };
        let top = if self.rpm_range.is_some() { 26.0 } else { 14.0 };
        Rect::from_min_max(pos2(r.left() + 48.0, r.top() + top), pos2(r.right() - right, r.bottom() - 32.0))
    }

    fn to_px(a: Rect, t: f64, d: f64) -> Pos2 {
        pos2(a.left() + ((t - T_MIN) / (T_MAX - T_MIN)) as f32 * a.width(), a.bottom() - (d / 100.0) as f32 * a.height())
    }

    fn from_px(a: Rect, p: Pos2) -> [f64; 2] {
        let t = T_MIN + ((p.x - a.left()) / a.width()) as f64 * (T_MAX - T_MIN);
        let d = ((a.bottom() - p.y) / a.height()) as f64 * 100.0;
        [t.clamp(T_MIN, T_MAX).round(), d.clamp(0.0, 100.0).round()]
    }

    fn hit(&self, a: Rect, pos: Pos2) -> Option<usize> {
        self.points.iter().position(|[t, d]| {
            let q = Self::to_px(a, *t, *d);
            (q.x - pos.x).abs() + (q.y - pos.y).abs() < 14.0
        })
    }

    pub fn show(&mut self, ui: &mut Ui, t: &Tokens, enabled: bool, height: f32) -> CurveEvents {
        let mut ev = CurveEvents::default();
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        let a = self.area(rect);
        let interactive = enabled && self.fixed.is_none();
        let before = self.selected;
        if interactive {
            let pos = resp.interact_pointer_pos().or_else(|| resp.hover_pos());
            if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let i = self.hit(a, p);
                    self.selected = i.map(|i| i as i32).unwrap_or(-1);
                    if resp.drag_started() {
                        self.drag = i;
                        self.moved = false;
                    }
                }
            }
            if let (Some(i), true, Some(p)) = (self.drag, resp.dragged(), pos) {
                let np = Self::from_px(a, p);
                if self.points[i] != np {
                    self.points[i] = np;
                    self.drag = Some(self.resort(np));
                    self.moved = true;
                }
            }
            if resp.drag_stopped() && self.drag.take().is_some() && self.moved {
                ev.changed = true;
            }
            if resp.double_clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    if self.hit(a, p).is_none() {
                        let np = Self::from_px(a, p);
                        self.points.push(np);
                        self.resort(np);
                        ev.changed = true;
                    }
                }
            }
            if resp.secondary_clicked() {
                if let Some(i) = resp.interact_pointer_pos().and_then(|p| self.hit(a, p)) {
                    if self.points.len() > 2 {
                        self.points.remove(i);
                        self.selected = -1;
                        ev.changed = true;
                    }
                }
            }
            if resp.hovered() && self.drag.is_none() && resp.hover_pos().and_then(|p| self.hit(a, p)).is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        ev.selected = before != self.selected;
        self.paint(ui, t, rect, a, enabled);
        ev
    }

    fn paint(&self, ui: &Ui, t: &Tokens, rect: Rect, a: Rect, enabled: bool) {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(8), t.input);
        let grid = Stroke::new(1.0_f32, t.grid);
        let small = FontId::proportional(11.0);
        for d in (0..=100).step_by(20) {
            let y = Self::to_px(a, T_MIN, d as f64).y;
            p.line_segment([pos2(a.left(), y), pos2(a.right(), y)], grid);
            p.text(pos2(rect.left() + 42.0, y), Align2::RIGHT_CENTER, format!("{d}%"), small.clone(), t.muted);
            if let Some((lo, hi)) = self.rpm_range {
                let rpm = crate::layout::py_round(lo as f64 + d as f64 / 100.0 * (hi - lo) as f64);
                p.text(pos2(a.right() + 6.0, y), Align2::LEFT_CENTER, rpm.to_string(), small.clone(), t.muted);
            }
        }
        if self.rpm_range.is_some() {
            p.text(pos2(a.right() + 6.0, rect.top() + 8.0), Align2::LEFT_CENTER, "RPM", small.clone(), t.muted);
        }
        for temp in (T_MIN as i64..=T_MAX as i64).step_by(10) {
            let x = Self::to_px(a, temp as f64, 0.0).x;
            p.line_segment([pos2(x, a.top()), pos2(x, a.bottom())], grid);
            p.text(pos2(x, a.bottom() + 12.0), Align2::CENTER_CENTER, format!("{temp}°C"), small.clone(), t.muted);
        }
        let accent = if enabled { t.accent } else { t.disabled };
        let line: Vec<[f64; 2]> = match self.fixed {
            Some(f) => vec![[T_MIN, f], [T_MAX, f]],
            None => self.points.clone(),
        };
        let mut path = vec![Self::to_px(a, T_MIN, line[0][1])];
        path.extend(line.iter().map(|[tt, d]| Self::to_px(a, *tt, *d)));
        path.push(Self::to_px(a, T_MAX, line[line.len() - 1][1]));
        // fill under the curve as vertical quads (the area isn't always convex)
        // mixed by hand (like Qt's alpha 40 over the canvas) so it looks the same on every GL setup
        let fill = lerp_color(t.input, accent, 40.0 / 255.0);
        // one mesh without anti-aliasing, so neighbouring slices leave no seams
        let mut mesh = egui::Mesh::default();
        for w in path.windows(2) {
            let (p0, p1) = (w[0], w[1]);
            if (p1.x - p0.x).abs() < 0.01 {
                continue;
            }
            let i = mesh.vertices.len() as u32;
            for q in [p0, p1, pos2(p1.x, a.bottom()), pos2(p0.x, a.bottom())] {
                mesh.colored_vertex(q, fill);
            }
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i, i + 2, i + 3);
        }
        p.add(Shape::mesh(mesh));
        // grid lines again on top of the (opaque) fill, as a translucent fill would show them
        let grid_on_fill = Stroke::new(1.0_f32, lerp_color(t.grid, accent, 0.12));
        for d in (20..100).step_by(20) {
            let y = Self::to_px(a, T_MIN, d as f64).y;
            p.line_segment([pos2(a.left(), y), pos2(a.right(), y)], grid_on_fill);
        }
        for temp in (T_MIN as i64 + 10..T_MAX as i64).step_by(10) {
            let x = Self::to_px(a, temp as f64, 0.0).x;
            p.line_segment([pos2(x, a.top()), pos2(x, a.bottom())], grid_on_fill);
        }
        p.add(Shape::line(path, Stroke::new(2.5_f32, accent)));
        if self.fixed.is_none() {
            for (i, [tt, d]) in self.points.iter().enumerate() {
                let sel = i as i32 == self.selected;
                let c = Self::to_px(a, *tt, *d);
                p.circle(c, if sel { 7.5 } else { 6.0 }, if sel { accent } else { t.handle }, Stroke::new(2.0_f32, accent));
            }
        }
        if let Some(cur) = self.current {
            let x = Self::to_px(a, cur.clamp(T_MIN, T_MAX), 0.0).x;
            p.extend(Shape::dashed_line(&[pos2(x, a.top()), pos2(x, a.bottom())], Stroke::new(1.5_f32, t.marker), 5.0, 4.0));
            let pts: Vec<(f64, f64)> = self.points.iter().map(|p| (p[0], p[1])).collect();
            let duty = self.fixed.unwrap_or_else(|| crate::config::interpolate(&pts, cur));
            let mut label = format!("{cur:.0}°C → {duty:.0}%");
            if let Some((lo, hi)) = self.rpm_range {
                label += &format!(" ({} RPM)", crate::layout::py_round(lo as f64 + duty / 100.0 * (hi - lo) as f64));
            }
            let flip = x + 6.0 + 190.0 > a.right();
            let (pos, al) = if flip { (pos2(x - 6.0, a.top()), Align2::RIGHT_TOP) } else { (pos2(x + 6.0, a.top()), Align2::LEFT_TOP) };
            p.text(pos, al, label, FontId::proportional(12.0), t.marker);
        }
    }
}

// --- LED preview -------------------------------------------------------------------

/// Animated preview of an effect spec on a device's LED zones (drawn as rings).
pub struct LedPreview {
    t0: Instant,
}

impl Default for LedPreview {
    fn default() -> Self {
        LedPreview { t0: Instant::now() }
    }
}

impl LedPreview {
    pub fn show(&self, ui: &mut Ui, t: &Tokens, spec: &Value, zones: &[usize]) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(8), t.canvas);
        let zones: Vec<usize> = if zones.is_empty() { vec![24] } else { zones.to_vec() };
        let colors = effects::frame(spec, self.t0.elapsed().as_secs_f64(), &zones);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
        let shown = &zones[..zones.len().min(8)];
        let n = shown.len() as f32;
        let (w, h) = (rect.width(), rect.height());
        let size = (h - 20.0).min((w - 20.0) / n.max(1.0) - 10.0);
        if size <= 10.0 {
            return;
        }
        let mut idx = 0;
        for (zi, &count) in shown.iter().enumerate() {
            let cx = rect.left() + 10.0 + (w - 20.0) / n * (zi as f32 + 0.5);
            let cy = rect.center().y;
            let r = size / 2.0 - 6.0;
            if count > 40 && shown.len() == 1 {
                let sw = w - 40.0;
                for i in 0..count {
                    let c = colors.get(idx + i).copied().unwrap_or((0, 0, 0));
                    let x = rect.left() + 20.0 + i as f32 * sw / count as f32;
                    p.rect_filled(Rect::from_min_size(pos2(x, cy - 12.0), vec2((sw / count as f32 - 2.0).max(2.0), 24.0)), CornerRadius::same(2), c32(c));
                }
            } else {
                for i in 0..count {
                    let ang = std::f32::consts::TAU * i as f32 / count as f32 - std::f32::consts::FRAC_PI_2;
                    let c = colors.get(idx + i).copied().unwrap_or((0, 0, 0));
                    p.circle_filled(pos2(cx + r * ang.cos(), cy + r * ang.sin()), (size / 22.0).max(3.0), c32(c));
                }
            }
            idx += count;
        }
    }
}

// --- MC-3 preview --------------------------------------------------------------------

/// The Thermalright MC-3 Digital's four digits, drawn from the same mask and
/// colours the daemon sends.
pub struct Mc3Preview {
    t0: Instant,
    renderer: tr::ColorRenderer,
}

impl Default for Mc3Preview {
    fn default() -> Self {
        Mc3Preview { t0: Instant::now(), renderer: tr::ColorRenderer::default() }
    }
}

// segment rectangles of one digit in a 40 x 70 box: a b c d e f g
const SEGS: [(f32, f32, f32, f32); 7] = [(6., 0., 28., 6.), (34., 5., 6., 28.), (34., 37., 6., 28.), (6., 64., 28., 6.), (0., 37., 6., 28.), (0., 5., 6., 28.), (6., 32., 28., 6.)];

impl Mc3Preview {
    pub fn frame(&mut self, spec: &Value, values: &Readings, global: Option<&Value>, t: f64) -> Vec<(u8, u8, u8)> {
        let groups = tr::mc3_groups().len();
        let sync: Option<Vec<(u8, u8, u8)>> = (spec.get("mode").and_then(|m| m.as_str()) == Some("sync")).then(|| match global {
            Some(g) if !matches!(g.get("effect").and_then(|e| e.as_str()), None | Some("none")) => effects::frame(g, t, &[groups]),
            _ => vec![(255, 255, 255); groups],
        });
        let unit = spec.get("unit").and_then(|u| u.as_str()).unwrap_or("C");
        let mask = tr::display_mask(tr::display_source(spec, t), values, unit);
        tr::compose(&mask, &self.renderer.group_colors(spec, t, values, groups, sync.as_deref()))
    }

    pub fn show(&mut self, ui: &mut Ui, t: &Tokens, spec: &Value, values: &Readings, global: Option<&Value>) {
        let colors = self.frame(spec, values, global, self.t0.elapsed().as_secs_f64());
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::same(8), t.canvas);
        let scale = ((rect.width() - 20.0) / 300.0).min((rect.height() - 20.0) / 100.0);
        let ox = rect.left() + (rect.width() - 300.0 * scale) / 2.0;
        let oy = rect.top() + (rect.height() - 100.0 * scale) / 2.0;
        let body = Rect::from_min_size(pos2(ox, oy), vec2(300.0 * scale, 100.0 * scale));
        p.rect(body, CornerRadius::same((14.0 * scale) as u8), Color32::BLACK, Stroke::new(2.0_f32, Color32::from_rgb(0x22, 0x2a, 0x35)), StrokeKind::Inside);
        let dark = Color32::from_rgb(0x1a, 0x1d, 0x22);
        let lit = |i: usize| {
            let c = colors.get(i).copied().unwrap_or((0, 0, 0));
            if c == (0, 0, 0) {
                dark
            } else {
                c32(c)
            }
        };
        for d in 0..4 {
            let dx = ox + (24.0 + d as f32 * 56.0) * scale;
            let dy = oy + 15.0 * scale;
            for ((x, y, w, h), led) in SEGS.iter().zip(tr::mc3_digit(d)) {
                let r = Rect::from_min_size(pos2(dx + x * scale, dy + y * scale), vec2(w * scale, h * scale));
                p.rect_filled(r, CornerRadius::same((2.0 * scale) as u8), lit(led));
            }
        }
        p.circle_filled(pos2(ox + 186.0 * scale, oy + 10.0 * scale), 4.0 * scale, lit(tr::IND_DEGREE));
        let f = FontId::proportional((18.0 * scale).max(8.0));
        for (idx, label, y) in [(tr::IND_MT, "MT", 38.0), (tr::IND_G, "G", 74.0)] {
            p.text(pos2(ox + 250.0 * scale, oy + y * scale), Align2::LEFT_BOTTOM, label, f.clone(), lit(idx));
        }
    }
}
