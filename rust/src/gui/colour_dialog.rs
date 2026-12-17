//! The colour button and its "Pick a colour" dialog. The Python app used Qt's
//! QColorDialog, so this follows its layout: basic colours, custom colours,
//! a hue/saturation field with a value bar, HSV and RGB fields, an HTML hex
//! field, and OK / Cancel. The colour only changes when OK is pressed.

use super::theme;
use super::widgets::{parse_hex, to_hex};
use egui::{pos2, vec2, Align, Color32, CornerRadius, Id, Layout, Mesh, Rect, Sense, Shape, Stroke, StrokeKind, Ui};
use serde_json::{json, Value};

const CELL: egui::Vec2 = egui::Vec2 { x: 26.0, y: 22.0 };
const GAP: f32 = 4.0;
const FIELD_W: f32 = 200.0;
const FIELD_H: f32 = 180.0;
const BAR_W: f32 = 18.0;
const CUSTOM_SLOTS: usize = 16;

/// Qt's 48 basic colours, in Qt's order (shown column by column, six rows).
pub fn basic_colours() -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(48);
    for g in 0..4u32 {
        for r in 0..4u32 {
            for b in 0..3u32 {
                out.push([(r * 255 / 3) as u8, (g * 255 / 3) as u8, (b * 255 / 2) as u8]);
            }
        }
    }
    out
}

/// h in 0..=359, s and v in 0..=255, as Qt's colour dialog shows them.
pub fn hsv_to_rgb(h: i32, s: i32, v: i32) -> [u8; 3] {
    let h = h.rem_euclid(360) as f32 / 60.0;
    let s = s.clamp(0, 255) as f32 / 255.0;
    let v = v.clamp(0, 255) as f32 / 255.0;
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    let (r, g, b) = match i as i32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8]
}

/// Returns (h, s, v); h is None for greys, where hue has no meaning.
pub fn rgb_to_hsv(c: [u8; 3]) -> (Option<i32>, i32, i32) {
    let [r, g, b] = c.map(|x| x as f32);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let v = max.round() as i32;
    let s = if max == 0.0 { 0 } else { (d / max * 255.0).round() as i32 };
    if d == 0.0 {
        return (None, s, v);
    }
    let h = if max == r {
        60.0 * ((g - b) / d)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (Some((h.round() as i32).rem_euclid(360)), s, v)
}

fn load_custom() -> Vec<[u8; 3]> {
    let mut out = vec![[255, 255, 255]; CUSTOM_SLOTS];
    if let Some(Value::Array(list)) = theme::load_pref("custom_colours") {
        for (slot, v) in out.iter_mut().zip(list.iter()) {
            if let Some((r, g, b)) = v.as_str().and_then(crate::effects::parse_hex) {
                *slot = [r, g, b];
            }
        }
    }
    out
}

fn save_custom(list: &[[u8; 3]]) {
    theme::save_pref("custom_colours", json!(list.iter().map(|c| to_hex(*c)).collect::<Vec<_>>()));
}

#[derive(Clone)]
struct Dialog {
    owner: Id,
    h: i32,
    s: i32,
    v: i32,
    rgb: [u8; 3],
    hex: String,
    custom: Vec<[u8; 3]>,
    next_custom: usize,
}

impl Dialog {
    fn new(owner: Id, c: [u8; 3]) -> Self {
        let mut d = Self {
            owner,
            h: 0,
            s: 0,
            v: 0,
            rgb: c,
            hex: String::new(),
            custom: load_custom(),
            next_custom: 0,
        };
        d.set_rgb(c);
        d
    }

    fn set_rgb(&mut self, c: [u8; 3]) {
        let (h, s, v) = rgb_to_hsv(c);
        if let Some(h) = h {
            self.h = h;
        }
        self.s = s;
        self.v = v;
        self.rgb = c;
        self.hex = to_hex(c);
    }

    fn set_hsv(&mut self, h: i32, s: i32, v: i32) {
        self.h = h.clamp(0, 359);
        self.s = s.clamp(0, 255);
        self.v = v.clamp(0, 255);
        self.rgb = hsv_to_rgb(self.h, self.s, self.v);
        self.hex = to_hex(self.rgb);
    }
}

fn c32(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn state_id() -> Id {
    Id::new("lconnect_colour_dialog")
}

/// A colour button that opens the "Pick a colour" dialog.
/// Returns true when the user pressed OK on a different colour.
pub fn color_button(ui: &mut Ui, hex: &mut String) -> bool {
    let current = parse_hex(hex);
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 28.0), Sense::click());
    let border = if resp.hovered() {
        ui.visuals().selection.bg_fill
    } else {
        ui.visuals().widgets.inactive.bg_stroke.color
    };
    ui.painter().rect(
        rect.shrink(1.0),
        CornerRadius::same(6),
        current,
        Stroke::new(2.0_f32, border),
        StrokeKind::Inside,
    );
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    if resp.clicked() {
        let d = Dialog::new(resp.id, [current.r(), current.g(), current.b()]);
        ui.data_mut(|m| m.insert_temp(state_id(), Some(d)));
    }
    let Some(mut d) = ui.data(|m| m.get_temp::<Option<Dialog>>(state_id())).flatten() else {
        return false;
    };
    if d.owner != resp.id {
        return false;
    }

    let mut outcome: Option<bool> = None; // Some(true) = OK, Some(false) = Cancel
    let modal = egui::Modal::new(Id::new("lconnect_colour_dialog_modal")).show(ui.ctx(), |ui| dialog_ui(ui, &mut d, &mut outcome));
    if modal.is_top_modal && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        outcome = Some(false);
    }
    match outcome {
        None => {
            ui.data_mut(|m| m.insert_temp(state_id(), Some(d)));
            false
        }
        Some(ok) => {
            ui.data_mut(|m| m.insert_temp::<Option<Dialog>>(state_id(), None));
            let new = to_hex(d.rgb);
            if ok && new != to_hex([current.r(), current.g(), current.b()]) {
                *hex = new;
                true
            } else {
                false
            }
        }
    }
}

fn swatch_cell(ui: &mut Ui, c: [u8; 3], selected: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(CELL, Sense::click());
    let v = ui.visuals();
    let ring = if selected || resp.hovered() {
        v.selection.bg_fill
    } else {
        v.widgets.inactive.bg_stroke.color
    };
    ui.painter()
        .rect_filled(r, CornerRadius::same(3), if selected { ring } else { Color32::TRANSPARENT });
    ui.painter()
        .rect(r.shrink(3.0), CornerRadius::same(2), c32(c), Stroke::new(1.0_f32, ring), StrokeKind::Inside);
    resp.on_hover_text(to_hex(c))
}

fn dialog_ui(ui: &mut Ui, d: &mut Dialog, outcome: &mut Option<bool>) {
    ui.label(egui::RichText::new("Pick a colour").size(16.0).strong());
    ui.add_space(8.0);
    ui.horizontal_top(|ui| {
        // left: basic and custom colours
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            ui.label("Basic colours");
            let basic = basic_colours();
            for row in 0..6 {
                ui.horizontal(|ui| {
                    for col in 0..8 {
                        let c = basic[row + col * 6];
                        if swatch_cell(ui, c, c == d.rgb).clicked() {
                            d.set_rgb(c);
                        }
                    }
                });
            }
            ui.add_space(8.0);
            ui.label("Custom colours");
            for row in 0..2 {
                ui.horizontal(|ui| {
                    for col in 0..8 {
                        let n = row * 8 + col;
                        let c = d.custom[n];
                        if swatch_cell(ui, c, n == d.next_custom).clicked() {
                            d.set_rgb(c);
                            d.next_custom = n;
                        }
                    }
                });
            }
            ui.add_space(4.0);
            if ui
                .add_sized(vec2(8.0 * CELL.x + 7.0 * GAP, 26.0), egui::Button::new("Add to custom colours"))
                .clicked()
            {
                let n = d.next_custom % CUSTOM_SLOTS;
                d.custom[n] = d.rgb;
                d.next_custom = (n + 1) % CUSTOM_SLOTS;
                save_custom(&d.custom);
            }
        });
        ui.add_space(16.0);
        // right: hue/saturation field, value bar, fields
        ui.vertical(|ui| {
            ui.horizontal_top(|ui| {
                hs_field(ui, d);
                ui.add_space(8.0);
                value_bar(ui, d);
            });
            ui.add_space(10.0);
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(56.0, 84.0), Sense::hover());
                let stroke = ui.visuals().widgets.inactive.bg_stroke.color;
                ui.painter()
                    .rect(r, CornerRadius::same(4), c32(d.rgb), Stroke::new(1.0_f32, stroke), StrokeKind::Inside);
                ui.add_space(8.0);
                ui.vertical(|ui| number_fields(ui, d));
            });
        });
    });
    ui.add_space(12.0);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        if ui.add_sized(vec2(80.0, 28.0), egui::Button::new("Cancel")).clicked() {
            *outcome = Some(false);
        }
        if ui.add_sized(vec2(80.0, 28.0), egui::Button::new("OK")).clicked() {
            *outcome = Some(true);
        }
    });
}

/// Hue across, saturation down (full at the top), at full value, like Qt.
fn hs_field(ui: &mut Ui, d: &mut Dialog) {
    let (rect, resp) = ui.allocate_exact_size(vec2(FIELD_W, FIELD_H), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked()) {
        let h = ((p.x - rect.left()) / rect.width() * 359.0).round() as i32;
        let s = (255.0 - (p.y - rect.top()) / rect.height() * 255.0).round() as i32;
        let v = if d.v == 0 { 255 } else { d.v };
        d.set_hsv(h, s, v);
    }
    const NX: usize = 36;
    const NY: usize = 6;
    let mut mesh = Mesh::default();
    for j in 0..=NY {
        for i in 0..=NX {
            let x = rect.left() + rect.width() * i as f32 / NX as f32;
            let y = rect.top() + rect.height() * j as f32 / NY as f32;
            let h = (359.0 * i as f32 / NX as f32) as i32;
            let s = (255.0 * (1.0 - j as f32 / NY as f32)) as i32;
            mesh.colored_vertex(pos2(x, y), c32(hsv_to_rgb(h, s, 255)));
        }
    }
    let w = (NX + 1) as u32;
    for j in 0..NY as u32 {
        for i in 0..NX as u32 {
            let a = j * w + i;
            mesh.add_triangle(a, a + 1, a + w);
            mesh.add_triangle(a + 1, a + w + 1, a + w);
        }
    }
    let p = ui.painter_at(rect.expand(1.0));
    p.add(Shape::mesh(mesh));
    p.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0_f32, ui.visuals().widgets.inactive.bg_stroke.color),
        StrokeKind::Outside,
    );
    // crosshair at the current hue and saturation
    let cx = rect.left() + d.h as f32 / 359.0 * rect.width();
    let cy = rect.top() + (255 - d.s) as f32 / 255.0 * rect.height();
    let k = Stroke::new(2.0_f32, Color32::BLACK);
    p.line_segment([pos2(cx - 8.0, cy), pos2(cx - 3.0, cy)], k);
    p.line_segment([pos2(cx + 3.0, cy), pos2(cx + 8.0, cy)], k);
    p.line_segment([pos2(cx, cy - 8.0), pos2(cx, cy - 3.0)], k);
    p.line_segment([pos2(cx, cy + 3.0), pos2(cx, cy + 8.0)], k);
}

/// Value from full (top) to black (bottom) for the current hue and saturation.
fn value_bar(ui: &mut Ui, d: &mut Dialog) {
    let (outer, resp) = ui.allocate_exact_size(vec2(BAR_W + 10.0, FIELD_H), Sense::click_and_drag());
    let rect = Rect::from_min_size(outer.min, vec2(BAR_W, FIELD_H));
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked()) {
        let v = (255.0 - (p.y - rect.top()) / rect.height() * 255.0).round() as i32;
        d.set_hsv(d.h, d.s, v);
    }
    let mut mesh = Mesh::default();
    let top = c32(hsv_to_rgb(d.h, d.s, 255));
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), Color32::BLACK);
    mesh.colored_vertex(rect.right_bottom(), Color32::BLACK);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    let p = ui.painter();
    p.add(Shape::mesh(mesh));
    let line = ui.visuals().widgets.inactive.bg_stroke.color;
    p.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0_f32, line), StrokeKind::Outside);
    // arrow to the right of the bar, pointing at the current value
    let y = rect.top() + (255 - d.v) as f32 / 255.0 * rect.height();
    let x = rect.right() + 2.0;
    p.add(Shape::convex_polygon(
        vec![pos2(x, y), pos2(x + 7.0, y - 5.0), pos2(x + 7.0, y + 5.0)],
        ui.visuals().strong_text_color(),
        Stroke::NONE,
    ));
}

fn number_fields(ui: &mut Ui, d: &mut Dialog) {
    egui::Grid::new("colour_dialog_fields").num_columns(4).spacing(vec2(6.0, 6.0)).show(ui, |ui| {
        let (mut h, mut s, mut v) = (d.h, d.s, d.v);
        let [mut r, mut g, mut b] = d.rgb.map(i32::from);
        let mut hsv = false;
        let mut rgb = false;
        let field = |ui: &mut Ui, x: &mut i32, max: i32| ui.add_sized(vec2(48.0, 20.0), egui::DragValue::new(x).range(0..=max)).changed();
        ui.label("Hue:");
        hsv |= field(ui, &mut h, 359);
        ui.label("Red:");
        rgb |= field(ui, &mut r, 255);
        ui.end_row();
        ui.label("Sat:");
        hsv |= field(ui, &mut s, 255);
        ui.label("Green:");
        rgb |= field(ui, &mut g, 255);
        ui.end_row();
        ui.label("Val:");
        hsv |= field(ui, &mut v, 255);
        ui.label("Blue:");
        rgb |= field(ui, &mut b, 255);
        ui.end_row();
        if hsv {
            d.set_hsv(h, s, v);
        } else if rgb {
            d.set_rgb([r, g, b].map(|x| x.clamp(0, 255) as u8));
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("HTML:");
        let id = Id::new("colour_dialog_hex");
        let mut text = ui.data(|m| m.get_temp::<String>(id)).unwrap_or_else(|| d.hex.clone());
        let resp = ui.add(egui::TextEdit::singleline(&mut text).desired_width(84.0).font(egui::TextStyle::Monospace));
        if resp.changed() {
            let t = text.trim();
            let t = if t.starts_with('#') { t.to_string() } else { format!("#{t}") };
            if t.len() == 7 {
                if let Some((rr, gg, bb)) = crate::effects::parse_hex(&t) {
                    d.set_rgb([rr, gg, bb]);
                }
            }
        }
        if !resp.has_focus() {
            text = d.hex.clone();
        }
        ui.data_mut(|m| m.insert_temp(id, text));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_colours_match_qt() {
        let b = basic_colours();
        assert_eq!(b.len(), 48);
        assert_eq!(b[0], [0, 0, 0]);
        assert_eq!(b[2], [0, 0, 255]);
        assert_eq!(b[3], [85, 0, 0]);
        assert_eq!(b[47], [255, 255, 255]);
    }

    #[test]
    fn hsv_round_trip() {
        for c in [[255, 0, 0], [0, 128, 255], [18, 200, 77], [255, 255, 255], [0, 0, 0], [120, 120, 120]] {
            let (h, s, v) = rgb_to_hsv(c);
            let back = hsv_to_rgb(h.unwrap_or(0), s, v);
            for i in 0..3 {
                assert!((back[i] as i32 - c[i] as i32).abs() <= 2, "{c:?} -> {back:?}");
            }
        }
        assert_eq!(rgb_to_hsv([255, 0, 0]), (Some(0), 255, 255));
        assert_eq!(rgb_to_hsv([128, 128, 128]).0, None);
    }
}
