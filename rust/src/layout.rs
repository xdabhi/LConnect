//! Custom LCD layouts: modules placed anywhere on the screen.  Same config
//! format as the Python version (see lconnect/layout.py): a "sensors" screen
//! spec may carry a `modules` list; positions are fractions of the logical
//! canvas, `size` is a fraction of its height.

use crate::config::{num, truthy, Get};
use crate::draw::{self, Font, Rgb};
use crate::effects::parse_color;
use crate::sensors::metric_info;
use chrono::{DateTime, Local, Timelike};
use image::RgbImage;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use tiny_skia::Pixmap;

pub type Values = BTreeMap<String, Option<f64>>;

pub const MODULE_TYPES: &[(&str, &str)] = &[
    ("gauge", "Gauge ring"),
    ("value", "Readout"),
    ("bar", "Bar"),
    ("clock", "Clock / date"),
    ("text", "Text"),
    ("line", "Line"),
];

pub fn styles(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "gauge" => &[("hero", "Label inside, above"), ("tile", "Label inside, below")],
        "value" => &[("stack", "Label under the number"), ("above", "Label over the number"), ("inline", "Label, number, unit in a row")],
        "bar" => &[("bar", "Label and value over a bar")],
        "clock" => &[("digital", "Digital"), ("analog", "Analog")],
        "text" => &[("text", "Text")],
        "line" => &[("v", "Vertical"), ("h", "Horizontal")],
        _ => &[],
    }
}

pub const ANCHORS: &[&str] = &["lt", "mt", "rt", "lm", "mm", "rm", "lb", "mb", "rb"];
pub const VIDEO_EXTS: &[&str] = &[".mp4", ".mkv", ".webm", ".mov", ".avi", ".m4v", ".mpg", ".mpeg", ".ts"];
pub const LIGHT_GROUND: f64 = 140.0;

pub fn module_defaults() -> Value {
    json!({
        "type": "value", "metric": "cpu_temp", "x": 0.5, "y": 0.5, "anchor": "mm", "size": 0.12,
        "style": null, "label": "", "show_label": true, "show_unit": true, "uppercase": null,
        "color": "#ffffff", "label_color": "#aab4c3", "unit_color": null, "accent": null, "track": null,
        "bold": true, "italic": false, "font": "", "ring": null, "label_size": null, "width": 0.42,
        "format": "%H:%M", "text": "", "shadow": false, "shadow_color": "#000000",
        "warn_above": null, "warn_color": "#ff5050",
        "label_scale": 1.0, "unit_scale": 1.0, "round_ends": true, "label_bold": null, "label_italic": null, "label_font": "",
    })
}

/// A module with every field filled in and checked.
#[derive(Clone, Debug)]
pub struct Module {
    pub kind: String,
    pub style: String,
    pub metric: String,
    pub x: f64,
    pub y: f64,
    pub anchor: String,
    pub size: f64,
    pub width: f64,
    pub label: String,
    pub show_label: bool,
    pub show_unit: bool,
    pub uppercase: bool,
    pub color: Value,
    pub label_color: Value,
    pub unit_color: Value,
    pub accent: Value,
    pub track: Value,
    pub bold: bool,
    pub italic: bool,
    pub font: String,
    pub ring: Option<f64>,
    pub label_size: Option<f64>,
    pub format: String,
    pub text: String,
    pub shadow: bool,
    pub shadow_color: Value,
    pub warn_above: Option<f64>,
    pub warn_color: Value,
    pub family: String,
    /// Label and unit text size, as a multiple of each style's own size.
    pub label_scale: f64,
    pub unit_scale: f64,
    /// None: the style's own choice.
    pub label_bold: Option<bool>,
    pub label_italic: Option<bool>,
    /// Font family for the label ("" = the module's).
    pub label_font: String,
    pub label_family: String,
    /// Gauge rings with pill-shaped ends.
    pub round_ends: bool,
}

fn fnum(v: Option<&Value>, default: f64, lo: f64, hi: f64) -> f64 {
    let f = v.and_then(num).filter(|f| !f.is_nan()).unwrap_or(default);
    f.max(lo).min(hi)
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(Value::Bool(false)) => String::new(),
        Some(other) => other.to_string().trim_matches('"').to_string(),
    }
}

/// Fill in defaults and coerce bad values so a hand-edited config can't crash the renderer.
pub fn normalize_module(m: &Value) -> Module {
    let mut out = module_defaults();
    if let (Some(o), Some(src)) = (out.as_object_mut(), m.as_object()) {
        for (k, v) in src {
            o.insert(k.clone(), v.clone());
        }
    }
    let g = |k: &str| out.get(k);
    let mut kind = s(g("type"));
    let mut text = s(g("text"));
    if !MODULE_TYPES.iter().any(|t| t.0 == kind) {
        kind = "text".into();
        if text.is_empty() {
            text = "?".into();
        }
    }
    let st = styles(&kind);
    let mut style = s(g("style"));
    if !st.iter().any(|x| x.0 == style) {
        style = st[0].0.to_string();
    }
    let mut anchor = s(g("anchor"));
    if !ANCHORS.contains(&anchor.as_str()) {
        anchor = "mm".into();
    }
    let opt = |k: &str, d: f64, lo: f64, hi: f64| match g(k) {
        None | Some(Value::Null) => None,
        v => Some(fnum(v, d, lo, hi)),
    };
    let uppercase = match g("uppercase") {
        None | Some(Value::Null) => kind == "gauge",
        v => truthy(v),
    };
    let or = |k: &str, d: &str| {
        let v = s(g(k));
        if v.is_empty() {
            d.to_string()
        } else {
            v
        }
    };
    Module {
        style,
        metric: or("metric", "cpu_temp"),
        x: fnum(g("x"), 0.5, -0.5, 1.5),
        y: fnum(g("y"), 0.5, -0.5, 1.5),
        anchor,
        size: fnum(g("size"), 0.12, 0.005, 2.0),
        width: fnum(g("width"), 0.42, 0.01, 2.0),
        label: s(g("label")),
        show_label: truthy(g("show_label")),
        show_unit: truthy(g("show_unit")),
        uppercase,
        color: g("color").cloned().unwrap_or(Value::Null),
        label_color: g("label_color").cloned().unwrap_or(Value::Null),
        unit_color: g("unit_color").cloned().unwrap_or(Value::Null),
        accent: g("accent").cloned().unwrap_or(Value::Null),
        track: g("track").cloned().unwrap_or(Value::Null),
        bold: truthy(g("bold")),
        italic: truthy(g("italic")),
        font: s(g("font")),
        ring: opt("ring", 0.07, 0.01, 0.45),
        label_size: opt("label_size", 0.5, 0.1, 2.0),
        format: or("format", "%H:%M"),
        text,
        shadow: truthy(g("shadow")),
        shadow_color: g("shadow_color").cloned().unwrap_or(Value::Null),
        warn_above: match g("warn_above") {
            None | Some(Value::Null) => None,
            Some(v) => num(v),
        },
        warn_color: g("warn_color").cloned().unwrap_or(Value::Null),
        family: String::new(),
        label_scale: fnum(g("label_scale"), 1.0, 0.2, 4.0),
        unit_scale: fnum(g("unit_scale"), 1.0, 0.2, 4.0),
        label_bold: match g("label_bold") {
            None | Some(Value::Null) => None,
            v => Some(truthy(v)),
        },
        label_italic: match g("label_italic") {
            None | Some(Value::Null) => None,
            v => Some(truthy(v)),
        },
        label_font: s(g("label_font")),
        label_family: String::new(),
        round_ends: truthy(g("round_ends")),
        kind,
    }
}

/// `_color(v, default)`: a colour value, falling back when empty or bad.
pub fn color(v: &Value, default: Rgb) -> Rgb {
    if !truthy(Some(v)) {
        return default;
    }
    parse_color(v).unwrap_or(default)
}

pub fn hex(s: &str) -> Rgb {
    crate::effects::parse_hex(s).unwrap_or((255, 255, 255))
}

/// (label, value text, unit) for a metric.
pub fn metric_text(metric: &str, value: Option<f64>) -> (String, String, String) {
    let (label, unit) = match metric_info(metric) {
        Some((l, u)) => (l.to_string(), u.to_string()),
        None => (
            metric.rsplit('/').next().unwrap_or(metric).to_string(),
            if metric.starts_with("hwmon:") { "°C".into() } else { String::new() },
        ),
    };
    match value {
        None => (label, "--".into(), unit),
        Some(v) => {
            let t = if unit == "GB" { py_round_fmt(v, 1) } else { py_round_fmt(v, 0) };
            (label, t, unit)
        }
    }
}

/// Python's f"{v:.Nf}" (round half to even on the exact binary value).
pub fn py_round_fmt(v: f64, digits: usize) -> String {
    format!("{:.*}", digits, v)
}

pub fn gauge_fraction(metric: &str, value: Option<f64>) -> f64 {
    let Some(v) = value else { return 0.0 };
    let unit = metric_info(metric).map(|m| m.1).unwrap_or("°C");
    match unit {
        "%" => v / 100.0,
        "°C" => {
            let (lo, hi) = if metric == "coolant_temp" { (20.0, 50.0) } else { (20.0, 100.0) };
            (v - lo) / (hi - lo)
        }
        "RPM" => v / 3200.0,
        "MHz" => v / 6000.0,
        "MT/s" => v / 8000.0,
        _ => 0.0,
    }
}

pub fn luma(c: Rgb) -> f64 {
    0.299 * c.0 as f64 + 0.587 * c.1 as f64 + 0.114 * c.2 as f64
}

/// The unfilled part of rings and bars, and the default divider colour.
pub fn track_color(accent: Rgb, ground: Option<Rgb>) -> Rgb {
    let base = match ground {
        Some(g) if luma(g) > LIGHT_GROUND => ((g.0 as f64 * 0.8) as i64, (g.1 as f64 * 0.8) as i64, (g.2 as f64 * 0.8) as i64),
        _ => (40, 44, 52),
    };
    let mix = |c: u8, b: i64| (c as f64 * 0.25 + b as f64 * 0.75) as u8;
    (mix(accent.0, base.0), mix(accent.1, base.1), mix(accent.2, base.2))
}

// ---------------------------------------------------------------------------

struct Ctx<'a> {
    w: f64,
    h: f64,
    values: &'a Values,
    now: DateTime<Local>,
    accent: Rgb,
    font: String,
    ground: Option<&'a RgbImage>,
    ground_color: Rgb,
}

impl Ctx<'_> {
    fn value(&self, metric: &str) -> Option<f64> {
        self.values.get(metric).copied().flatten()
    }

    /// Average colour of the background under a box.
    fn ground_at(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> Rgb {
        let Some(g) = self.ground else { return self.ground_color };
        let (gx0, gy0) = (x0.max(0.0) as i64, y0.max(0.0) as i64);
        let (gx1, gy1) = ((x1.ceil() as i64).min(self.w as i64), (y1.ceil() as i64).min(self.h as i64));
        if gx1 <= gx0 || gy1 <= gy0 {
            return self.ground_color;
        }
        let (mut r, mut gg, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
        for y in gy0..gy1 {
            for x in gx0..gx1 {
                let p = g.get_pixel(x as u32, y as u32);
                r += p[0] as u64;
                gg += p[1] as u64;
                b += p[2] as u64;
                n += 1;
            }
        }
        (((r + n / 2) / n) as u8, ((gg + n / 2) / n) as u8, ((b + n / 2) / n) as u8)
    }
}

/// A drawing step, run once the module's box is placed.
type Op<'a> = Box<dyn Fn(&mut Pixmap, f64, f64) + 'a>;

fn font(size: f64, bold: bool, m: &Module) -> Font {
    Font::new(size.max(6.0).floor() as f32, bold, m.italic, &m.family)
}

/// The label's font: its own size, weight, slant and family where set.
fn label_font(size: f64, style_bold: bool, m: &Module) -> Font {
    let fam = if m.label_family.is_empty() { &m.family } else { &m.label_family };
    Font::new((size * m.label_scale).max(6.0).floor() as f32, m.label_bold.unwrap_or(style_bold), m.label_italic.unwrap_or(m.italic), fam)
}

/// The unit's font, sized by `unit_scale`.
fn unit_font(size: f64, bold: bool, m: &Module) -> Font {
    font(size * m.unit_scale, bold, m)
}

fn text_op<'a>(x: f64, y: f64, text: String, fnt: Font, fill: Rgb, anchor: &'static str, m: &Module) -> Op<'a> {
    let stroke = if m.shadow { ((fnt.size as f64 * 0.045).round()).max(1.0) as f32 } else { 0.0 };
    let shadow = color(&m.shadow_color, (0, 0, 0));
    Box::new(move |pm, ox, oy| draw::text(pm, (ox + x) as f32, (oy + y) as f32, &text, &fnt, fill, anchor, stroke, shadow))
}

fn colors(m: &Module, ctx: &Ctx, v: Option<f64>) -> (Rgb, Rgb) {
    let mut accent = color(&m.accent, ctx.accent);
    let mut col = color(&m.color, (255, 255, 255));
    if let (Some(w), Some(v)) = (m.warn_above, v) {
        if v > w {
            col = color(&m.warn_color, (255, 80, 80));
            accent = col;
        }
    }
    (accent, col)
}

fn track(m: &Module, ctx: &Ctx, accent: Rgb, x0: f64, y0: f64, x1: f64, y1: f64) -> Rgb {
    if truthy(Some(&m.track)) {
        return color(&m.track, track_color(accent, None));
    }
    track_color(accent, Some(ctx.ground_at(x0, y0, x1, y1)))
}

fn label_text(m: &Module, default: &str) -> String {
    let t = if m.label.is_empty() { default.to_string() } else { m.label.clone() };
    if m.uppercase {
        t.to_uppercase()
    } else {
        t
    }
}

type Drawn<'a> = (f64, f64, Vec<Op<'a>>);

fn gauge_geometry(style: &str) -> (f64, [(f64, f64); 3]) {
    // ring, [value, unit, label] as (offset from centre, font size), fractions of the diameter
    if style == "hero" {
        (0.07, [(-0.0348, 115.0 / 414.0), (0.1450, 0.085), (-0.2319, 28.0 / 414.0)])
    } else {
        (0.105, [(-0.02, 0.30), (0.205, 0.11), (0.43, 0.08)])
    }
}

fn draw_gauge<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let d = (m.size * ctx.h).round().max(8.0);
    let v = ctx.value(&m.metric);
    let (accent, col) = colors(m, ctx, v);
    let (label, val, unit) = metric_text(&m.metric, v);
    let (ring_frac, geo) = gauge_geometry(&m.style);
    let width = (d * m.ring.unwrap_or(ring_frac)).round().max(2.0);
    let frac = gauge_fraction(&m.metric, v).clamp(0.0, 1.0);
    let unit_col = color(&m.unit_color, accent);
    let label_col = color(&m.label_color, hex("#aab4c3"));
    let mut ops: Vec<Op> = Vec::new();
    ops.push(Box::new(move |pm, ox, oy| {
        let tr = track(m, ctx, accent, ox, oy, ox + d, oy + d);
        let (x, y, dd, w) = (ox as f32, oy as f32, d as f32, width as f32);
        if m.shadow {
            draw::arc(pm, x, y, dd, 135.0, 405.0, w + 4.0, color(&m.shadow_color, (0, 0, 0)), m.round_ends);
        }
        draw::arc(pm, x, y, dd, 135.0, 405.0, w, tr, m.round_ends);
        if frac > 0.0 {
            draw::arc(pm, x, y, dd, 135.0, 135.0 + 270.0 * frac as f32, w, accent, m.round_ends);
        }
    }));
    let c = d / 2.0;
    let (oy, fs) = geo[0];
    ops.push(text_op(c, c + oy * d, val, font(fs * d, m.bold, m), col, "mm", m));
    if m.show_unit && !unit.is_empty() {
        let (oy, fs) = geo[1];
        ops.push(text_op(c, c + oy * d, unit, unit_font(fs * d, false, m), unit_col, "mm", m));
    }
    if m.show_label {
        let (oy, fs) = geo[2];
        ops.push(text_op(c, c + oy * d, label_text(m, &label), label_font(fs * d, true, m), label_col, "mm", m));
    }
    (d, d, ops)
}

fn draw_value<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let fs = m.size * ctx.h;
    let v = ctx.value(&m.metric);
    let (_accent, col) = colors(m, ctx, v);
    let (label, val, unit) = metric_text(&m.metric, v);
    let label = label_text(m, &label);
    let unit_col = color(&m.unit_color, col);
    let label_col = color(&m.label_color, hex("#aab4c3"));
    let nf = font(fs, m.bold, m);
    let mut ops: Vec<Op> = Vec::new();
    if m.style == "inline" {
        let lf = label_font(fs * m.label_size.unwrap_or(0.45), true, m);
        let uf = unit_font(fs * 0.32, m.bold, m);
        let gap = fs * 0.18;
        let lw = if m.show_label { lf.length(&label) as f64 } else { 0.0 };
        let nw = nf.length(&val) as f64;
        let uw = if m.show_unit && !unit.is_empty() { uf.length(&unit) as f64 } else { 0.0 };
        let w = lw + if lw > 0.0 { gap } else { 0.0 } + nw + if uw > 0.0 { gap * 0.4 + uw } else { 0.0 };
        let (asc, desc) = nf.metrics();
        let h = (asc + desc) as f64;
        let base = asc as f64;
        let mut x = 0.0;
        if lw > 0.0 {
            ops.push(text_op(x, base - fs * 0.30, label, lf, label_col, "lm", m));
            x += lw + gap;
        }
        let cap = nf.ink_top("0") as f64;
        ops.push(text_op(x, base, val, nf, col, "ls", m));
        x += nw + gap * 0.4;
        if uw > 0.0 {
            ops.push(text_op(x, base + cap, unit, uf, unit_col, "lt", m));
        }
        return (w.ceil(), h, ops);
    }
    let num = if m.show_unit && (unit == "RPM" || unit == "MHz") {
        format!("{val} {unit}")
    } else if m.show_unit {
        format!("{val}{unit}")
    } else {
        val
    };
    let lfs = fs * m.label_size.unwrap_or(0.636) * m.label_scale;
    let lf = label_font(fs * m.label_size.unwrap_or(0.636), false, m);
    let nw = nf.length(&num) as f64;
    let lw = if m.show_label { lf.length(&label) as f64 } else { 0.0 };
    let w = nw.max(lw);
    let a = fs * 0.6;
    let (hx, ha) = match m.anchor.chars().next() {
        Some('l') => (0.0, "lm"),
        Some('r') => (w, "rm"),
        _ => (w / 2.0, "mm"),
    };
    if !m.show_label {
        ops.push(text_op(hx, a, num, nf, col, ha, m));
        return (w.ceil(), (a * 2.0).ceil(), ops);
    }
    let la = lfs * 0.6;
    let step = a + la + fs * 0.108;
    let h = step + a + la;
    if m.style == "above" {
        ops.push(text_op(hx, la, label, lf, label_col, ha, m));
        ops.push(text_op(hx, la + step, num, nf, col, ha, m));
    } else {
        ops.push(text_op(hx, a, num, nf, col, ha, m));
        ops.push(text_op(hx, a + step, label, lf, label_col, ha, m));
    }
    (w.ceil(), h.ceil(), ops)
}

fn draw_bar<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let fs = m.size * ctx.h;
    let v = ctx.value(&m.metric);
    let (accent, col) = colors(m, ctx, v);
    let (label, val, unit) = metric_text(&m.metric, v);
    let label = label_text(m, &label);
    let lf = font(fs, m.bold, m);
    let llf = label_font(fs, m.bold, m);
    let bw = (m.width * ctx.w).round().max(8.0);
    let thick = (fs * 0.7).round().max(2.0);
    let gap = (fs * 0.4).round().max(1.0);
    let lh = lf.line_height() as f64;
    let h = lh + gap + thick;
    let frac = gauge_fraction(&m.metric, v).clamp(0.0, 1.0);
    let label_col = color(&m.label_color, hex("#aab4c3"));
    let mut ops: Vec<Op> = Vec::new();
    if m.show_label {
        ops.push(text_op(0.0, 0.0, label, llf, label_col, "la", m));
    }
    let num = if m.show_unit && !unit.is_empty() { format!("{val} {unit}") } else { val };
    ops.push(text_op(bw, 0.0, num, lf, col, "ra", m));
    let y0 = lh + gap;
    ops.push(Box::new(move |pm, ox, oy| {
        let tr = track(m, ctx, accent, ox, oy + y0, ox + bw, oy + y0 + thick);
        let r = (thick / 2.0) as f32;
        let (x, y, t) = (ox as f32, (oy + y0) as f32, thick as f32);
        if m.shadow {
            draw::rounded_rect(pm, x - 1.0, y - 1.0, x + bw as f32 + 1.0, y + t + 1.0, r + 1.0, color(&m.shadow_color, (0, 0, 0)));
        }
        draw::rounded_rect(pm, x, y, x + bw as f32, y + t, r, tr);
        let fw = (bw * frac).round();
        if fw >= thick {
            draw::rounded_rect(pm, x, y, x + fw as f32, y + t, r, accent);
        } else if fw > 0.0 {
            draw::circle(pm, x + r, y + r, r, accent);
        }
    }));
    (bw, h, ops)
}

/// strftime with a fallback for formats chrono can't parse.
pub fn strftime(now: &DateTime<Local>, fmt: &str) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    if write!(s, "{}", now.format(fmt)).is_err() {
        s.clear();
        let _ = write!(s, "{}", now.format("%H:%M"));
    }
    s
}

pub fn clock_face(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, d: f32, now: &DateTime<Local>, col: Rgb, accent: Rgb, widths: Option<[f32; 5]>) {
    // widths: major tick, minor tick, hour, minute, second hand, centre dot (None = scale with the size)
    for i in 0..60 {
        let a = ((i * 6) as f32 - 90.0).to_radians();
        let major = i % 5 == 0;
        let inner = r * if major { 0.80 } else { 0.88 };
        let w = match widths {
            Some(ws) => ws[if major { 0 } else { 1 }],
            None => (d / 120.0 * if major { 2.0 } else { 1.0 }).round().max(1.0),
        };
        draw::line(pm, cx + inner * a.cos(), cy + inner * a.sin(), cx + r * a.cos(), cy + r * a.sin(), w,
                   if major { accent } else { (90, 95, 110) });
    }
    let (h, mi, sec) = (now.hour() as f32, now.minute() as f32, now.second() as f32);
    let hands = [
        (((h % 12.0) + mi / 60.0) / 12.0, 0.5, widths.map(|w| w[2]).unwrap_or((d / 40.0).round().max(1.0)), col),
        ((mi + sec / 60.0) / 60.0, 0.72, widths.map(|w| w[3]).unwrap_or((d / 57.0).round().max(1.0)), col),
        (sec / 60.0, 0.78, widths.map(|w| w[4]).unwrap_or((d / 133.0).round().max(1.0)), accent),
    ];
    for (frac, len, w, c) in hands {
        let a = (frac * 360.0 - 90.0).to_radians();
        draw::line(pm, cx, cy, cx + r * len * a.cos(), cy + r * len * a.sin(), w, c);
    }
}

fn draw_clock<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let col = color(&m.color, (255, 255, 255));
    let accent = color(&m.accent, ctx.accent);
    if m.style == "analog" {
        let d = (m.size * ctx.h).round().max(16.0);
        let now = ctx.now;
        return (d, d, vec![Box::new(move |pm, ox, oy| {
            let r = (d / 2.0) as f32;
            let (cx, cy) = (ox as f32 + r, oy as f32 + r);
            clock_face(pm, cx, cy, r, d as f32, &now, col, accent, None);
            draw::circle(pm, cx, cy, (d as f32 / 44.0).max(2.0), accent);
        })]);
    }
    let fnt = font(m.size * ctx.h, m.bold, m);
    let text = strftime(&ctx.now, &m.format);
    let w = fnt.length(&text) as f64;
    let lh = fnt.line_height() as f64;
    (w.ceil(), lh, vec![text_op(0.0, 0.0, text, fnt, col, "la", m)])
}

fn draw_text<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let fnt = font(m.size * ctx.h, m.bold, m);
    let body = if m.text.is_empty() { " ".to_string() } else { m.text.clone() };
    let lines: Vec<String> = body.split('\n').map(String::from).collect();
    let lh = fnt.line_height() as f64;
    let w = lines.iter().map(|l| fnt.length(l) as f64).fold(0.0, f64::max);
    let col = color(&m.color, (255, 255, 255));
    let (anchor, ax) = match m.anchor.chars().next() {
        Some('l') => ("la", 0.0),
        Some('r') => ("ra", w),
        _ => ("ma", w / 2.0),
    };
    let n = lines.len();
    let ops = lines.into_iter().enumerate().map(|(i, l)| text_op(ax, i as f64 * lh, l, fnt.clone(), col, anchor, m)).collect();
    (w.ceil(), lh * n as f64, ops)
}

fn draw_line<'a>(m: &'a Module, ctx: &'a Ctx<'a>) -> Drawn<'a> {
    let length = (m.size * ctx.h).round().max(1.0);
    let thick = (ctx.h * 0.00625).round().max(1.0);
    let (w, h) = if m.style == "v" { (thick, length) } else { (length, thick) };
    (w, h, vec![Box::new(move |pm, ox, oy| {
        let col = color(&m.accent, track_color(ctx.accent, Some(ctx.ground_at(ox, oy, ox + w, oy + h))));
        draw::rect(pm, ox as f32, oy as f32, (ox + w) as f32, (oy + h) as f32, col);
    })])
}

/// Top-left corner of a box whose anchor sits at the module's (x, y).
pub fn place(m: &Module, bw: f64, bh: f64, size: (u32, u32)) -> (i64, i64) {
    let (px, py) = (m.x * size.0 as f64, m.y * size.1 as f64);
    let mut a = m.anchor.chars();
    let left = px - match a.next() {
        Some('m') => bw / 2.0,
        Some('r') => bw,
        _ => 0.0,
    };
    let top = py - match a.next() {
        Some('m') => bh / 2.0,
        Some('b') => bh,
        _ => 0.0,
    };
    (py_round(left), py_round(top))
}

/// Python's round(): halves go to the even neighbour.
pub fn py_round(v: f64) -> i64 {
    let r = v.round();
    if (v - v.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        (r - v.signum()) as i64
    } else {
        r as i64
    }
}

/// Inverse of place(): the (x, y) fractions that put the module's box at `box`.
pub fn anchor_point(m: &Module, b: (f64, f64, f64, f64), size: (u32, u32)) -> (f64, f64) {
    let (x0, y0, x1, y1) = b;
    let mut a = m.anchor.chars();
    let px = x0 + match a.next() {
        Some('m') => (x1 - x0) / 2.0,
        Some('r') => x1 - x0,
        _ => 0.0,
    };
    let py = y0 + match a.next() {
        Some('m') => (y1 - y0) / 2.0,
        Some('b') => y1 - y0,
        _ => 0.0,
    };
    (px / size.0 as f64, py / size.1 as f64)
}

/// The classic dashboard, expressed as modules (used when a spec has none).
pub fn default_modules(size: (u32, u32), spec: &Value) -> Vec<Value> {
    let (w, h) = (size.0 as f64, size.1 as f64);
    let mut metrics: Vec<String> = spec
        .get("metrics")
        .and_then(|m| m.as_array())
        .filter(|a| !a.is_empty())
        .map(|a| a.iter().map(|v| s(Some(v))).collect())
        .unwrap_or_else(|| vec!["cpu_temp".to_string()]);
    metrics.truncate(6);
    let mut mods = Vec::new();
    if w <= h * 1.4 {
        let pad = (w * 0.07).floor();
        let d = w - 2.0 * pad;
        mods.push(json!({"type": "gauge", "style": "hero", "metric": metrics[0], "x": 0.5, "y": 0.5, "anchor": "mm", "size": d / h}));
        let rest: Vec<&String> = metrics.iter().skip(1).take(3).collect();
        if !rest.is_empty() {
            let slot = 0.56 / rest.len() as f64;
            for (i, met) in rest.iter().enumerate() {
                mods.push(json!({
                    "type": "value", "style": "stack", "metric": met, "x": 0.22 + slot * (i as f64 + 0.5),
                    "y": 0.72 - 0.6 * 0.055, "anchor": "mt", "size": 0.055,
                    "color": "#ebeef5", "label_color": "#8c96a5", "bold": true,
                }));
            }
        }
    } else {
        let n = metrics.len().clamp(1, 5);
        let clock_w = (w * 0.18).floor();
        let tile_w = (w - clock_w) / n as f64;
        let g = (tile_w * 0.8).floor().min((h * 0.78).floor());
        for (i, met) in metrics.iter().take(n).enumerate() {
            mods.push(json!({"type": "gauge", "style": "tile", "metric": met, "x": tile_w * (i as f64 + 0.5) / w, "y": 0.5,
                             "anchor": "mm", "size": g / h}));
        }
        let cx = (w - clock_w / 2.0) / w;
        mods.push(json!({"type": "line", "style": "v", "x": (w - clock_w) / w, "y": 0.5, "anchor": "mm", "size": 0.6}));
        mods.push(json!({"type": "clock", "style": "digital", "format": "%H:%M", "x": cx, "y": 0.45, "anchor": "mm", "size": 0.20}));
        mods.push(json!({"type": "clock", "style": "digital", "format": "%a %d %b", "x": cx, "y": 0.62, "anchor": "mm",
                         "size": 0.07, "bold": false, "color": "#aab4c3"}));
    }
    mods
}

fn ink(extra: Value) -> Value {
    let mut base = json!({"color": "#1c1c1e", "label_color": "#b3261e", "accent": "#1c1c1e", "track": "#d6d2c8", "warn_color": "#b3261e"});
    if let (Some(o), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    base
}

/// Ready-made layouts for the 480x480 HydroShift II LCD: (key, title, modules; None = classic).
pub fn presets() -> Vec<(&'static str, &'static str, Option<Vec<Value>>)> {
    vec![
        ("classic", "Classic dashboard", None),
        ("ink_panels", "Two framed panels (ink style)", Some(vec![
            ink(json!({"type": "value", "style": "inline", "metric": "cpu_temp", "label": "CPU Temp", "x": 0.396, "y": 0.183,
                       "anchor": "lm", "size": 0.121, "warn_above": 85})),
            ink(json!({"type": "value", "style": "inline", "metric": "gpu_temp", "label": "GPU Temp", "x": 0.396, "y": 0.496,
                       "anchor": "lm", "size": 0.121, "warn_above": 80})),
        ])),
        ("top_stats", "Stats along the top (ink style)", Some(vec![
            ink(json!({"label_color": "#6b6b70", "type": "bar", "metric": "cpu_load", "x": 0.046, "y": 0.06, "anchor": "lt",
                       "size": 0.035, "width": 0.425, "uppercase": true, "bold": false})),
            ink(json!({"label_color": "#6b6b70", "type": "bar", "metric": "gpu_load", "x": 0.046, "y": 0.18, "anchor": "lt",
                       "size": 0.035, "width": 0.425, "uppercase": true, "bold": false})),
            ink(json!({"label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "cpu_temp", "label": "CPU temp",
                       "x": 0.76, "y": 0.05, "anchor": "mt", "size": 0.11, "label_size": 0.32, "uppercase": true, "warn_above": 85})),
            ink(json!({"label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "gpu_temp", "label": "GPU temp",
                       "x": 0.76, "y": 0.25, "anchor": "mt", "size": 0.11, "label_size": 0.32, "uppercase": true, "warn_above": 80})),
            ink(json!({"label_color": "#6b6b70", "type": "value", "style": "stack", "metric": "cpu_freq", "label": "CPU clock",
                       "x": 0.046, "y": 0.31, "anchor": "lt", "size": 0.09, "label_size": 0.36, "uppercase": true})),
        ])),
        ("corner_clock", "Small gauges and a clock", Some(vec![
            json!({"type": "clock", "style": "digital", "format": "%H:%M", "x": 0.5, "y": 0.08, "anchor": "mt", "size": 0.16, "shadow": true}),
            json!({"type": "clock", "style": "digital", "format": "%a %d %b", "x": 0.5, "y": 0.27, "anchor": "mt", "size": 0.055,
                   "bold": false, "color": "#aab4c3", "shadow": true}),
            json!({"type": "gauge", "style": "tile", "metric": "cpu_temp", "x": 0.27, "y": 0.68, "anchor": "mm", "size": 0.40, "shadow": true}),
            json!({"type": "gauge", "style": "tile", "metric": "gpu_temp", "x": 0.73, "y": 0.68, "anchor": "mm", "size": 0.40, "shadow": true}),
        ])),
    ]
}

/// A sensible size for a freshly added module of each type.
pub fn new_module(kind: &str) -> Value {
    match kind {
        "gauge" => json!({"type": "gauge", "style": "tile", "size": 0.36}),
        "bar" => json!({"type": "bar", "metric": "cpu_load", "size": 0.04, "width": 0.42}),
        "clock" => json!({"type": "clock", "style": "digital", "size": 0.14}),
        "text" => json!({"type": "text", "text": "Hello", "size": 0.08}),
        "line" => json!({"type": "line", "style": "h", "size": 0.6}),
        _ => json!({"type": "value", "style": "stack", "size": 0.10}),
    }
}

pub fn modules_for(size: (u32, u32), spec: &Value) -> Vec<Module> {
    let raw = match spec.get("modules") {
        Some(Value::Array(a)) => a.clone(),
        _ => default_modules(size, spec),
    };
    raw.iter().map(normalize_module).collect()
}

/// Draw every module on a transparent canvas.  Returns the canvas and each module's box.
pub fn render_overlay(size: (u32, u32), spec: &Value, values: &Values, now: Option<DateTime<Local>>, ground: Option<&RgbImage>)
    -> (Pixmap, Vec<(i64, i64, i64, i64)>)
{
    let ctx = Ctx {
        w: size.0 as f64,
        h: size.1 as f64,
        values,
        now: now.unwrap_or_else(Local::now),
        accent: color(spec.get("accent").unwrap_or(&Value::Null), hex("#00d1ff")),
        font: spec.s("font").unwrap_or("").to_string(),
        ground: ground.filter(|g| g.dimensions() == size),
        ground_color: color(spec.get("background").unwrap_or(&Value::Null), hex("#05070c")),
    };
    let mut pm = draw::new_canvas(size.0, size.1);
    let mut boxes = Vec::new();
    let mut mods = modules_for(size, spec);
    for m in mods.iter_mut() {
        m.family = if m.font.is_empty() { ctx.font.clone() } else { m.font.clone() };
        m.label_family = m.label_font.clone();
    }
    for m in &mods {
        let (bw, bh, ops) = match m.kind.as_str() {
            "gauge" => draw_gauge(m, &ctx),
            "value" => draw_value(m, &ctx),
            "bar" => draw_bar(m, &ctx),
            "clock" => draw_clock(m, &ctx),
            "line" => draw_line(m, &ctx),
            _ => draw_text(m, &ctx),
        };
        let (ox, oy) = place(m, bw, bh, size);
        for op in &ops {
            op(&mut pm, ox as f64, oy as f64);
        }
        boxes.push((ox, oy, ox + bw as i64, oy + bh as i64));
    }
    (pm, boxes)
}

/// The background as it shows on the screen: darkened by `dim` percent.
pub fn dimmed(background: &RgbImage, dim: f64) -> RgbImage {
    let mut bg = background.clone();
    if dim > 0.0 {
        let k = (1.0 - dim / 100.0).clamp(0.0, 1.0);
        for p in bg.pixels_mut() {
            for c in p.0.iter_mut() {
                *c = (*c as f64 * k) as u8;
            }
        }
    }
    bg
}

pub fn compose(background: &RgbImage, overlay: &Pixmap, dim: f64) -> RgbImage {
    draw::over(&dimmed(background, dim), overlay)
}

/// "" (solid colour), "image", "gif" or "video" for a bg_path.
pub fn background_kind(path: &str) -> &'static str {
    if path.is_empty() {
        return "";
    }
    let ext = std::path::Path::new(path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
    if ext == ".gif" {
        "gif"
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        "video"
    } else {
        "image"
    }
}

/// Changes whenever the overlay would look different (sensor values, clock).
pub fn overlay_key(spec: &Value, size: (u32, u32), values: &Values, now: &DateTime<Local>) -> String {
    let mods = modules_for(size, spec);
    let mut vals: Vec<(String, Option<i64>)> = mods
        .iter()
        .filter(|m| matches!(m.kind.as_str(), "gauge" | "value" | "bar"))
        .map(|m| (m.metric.clone(), values.get(&m.metric).copied().flatten().map(py_round)))
        .collect();
    vals.sort();
    let clocks: Vec<String> = mods
        .iter()
        .filter(|m| m.kind == "clock")
        .map(|m| if m.style == "analog" { now.format("%H%M%S").to_string() } else { strftime(now, &m.format) })
        .collect();
    format!("{vals:?}{clocks:?}")
}

pub fn has_clock(spec: &Value, size: (u32, u32)) -> bool {
    modules_for(size, spec).iter().any(|m| m.kind == "clock")
}

pub fn seconds_to_next_tick() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    1.0 - now.subsec_nanos() as f64 / 1e9 + 0.02
}

/// The spec's modules as plain JSON (what the layout editor stores).
pub fn module_to_value(m: &Module) -> Value {
    let mut o = Map::new();
    let put = |o: &mut Map<String, Value>, k: &str, v: Value| {
        o.insert(k.to_string(), v);
    };
    put(&mut o, "type", json!(m.kind));
    put(&mut o, "style", json!(m.style));
    put(&mut o, "metric", json!(m.metric));
    put(&mut o, "x", json!(m.x));
    put(&mut o, "y", json!(m.y));
    put(&mut o, "anchor", json!(m.anchor));
    put(&mut o, "size", json!(m.size));
    put(&mut o, "width", json!(m.width));
    put(&mut o, "label", json!(m.label));
    put(&mut o, "show_label", json!(m.show_label));
    put(&mut o, "show_unit", json!(m.show_unit));
    put(&mut o, "uppercase", json!(m.uppercase));
    put(&mut o, "color", m.color.clone());
    put(&mut o, "label_color", m.label_color.clone());
    put(&mut o, "unit_color", m.unit_color.clone());
    put(&mut o, "accent", m.accent.clone());
    put(&mut o, "track", m.track.clone());
    put(&mut o, "bold", json!(m.bold));
    put(&mut o, "italic", json!(m.italic));
    put(&mut o, "font", json!(m.font));
    put(&mut o, "ring", json!(m.ring));
    put(&mut o, "label_size", json!(m.label_size));
    put(&mut o, "format", json!(m.format));
    put(&mut o, "text", json!(m.text));
    put(&mut o, "shadow", json!(m.shadow));
    put(&mut o, "shadow_color", m.shadow_color.clone());
    put(&mut o, "warn_above", json!(m.warn_above));
    put(&mut o, "warn_color", m.warn_color.clone());
    Value::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_fixes_bad_values() {
        let m = normalize_module(&json!({"type": "nope", "x": "abc", "size": 99, "anchor": "zz"}));
        assert_eq!(m.kind, "text");
        assert_eq!(m.text, "?");
        assert_eq!(m.x, 0.5);
        assert_eq!(m.size, 2.0);
        assert_eq!(m.anchor, "mm");
        let g = normalize_module(&json!({"type": "gauge"}));
        assert_eq!(g.style, "hero");
        assert!(g.uppercase);
    }

    #[test]
    fn text_and_fraction() {
        assert_eq!(metric_text("cpu_temp", Some(61.4)), ("CPU".into(), "61".into(), "°C".into()));
        assert_eq!(metric_text("mem_used_gb", Some(12.34)).1, "12.3");
        assert_eq!(metric_text("hwmon:x/temp1", None), ("temp1".into(), "--".into(), "°C".into()));
        assert!((gauge_fraction("coolant_temp", Some(35.0)) - 0.5).abs() < 1e-9);
        assert_eq!(track_color((0, 209, 255), None), (30, 85, 102));
    }

    #[test]
    fn place_and_back() {
        let m = normalize_module(&json!({"x": 0.5, "y": 0.5, "anchor": "rb"}));
        let (x, y) = place(&m, 100.0, 50.0, (480, 480));
        assert_eq!((x, y), (140, 190));
        let (fx, fy) = anchor_point(&m, (140.0, 190.0, 240.0, 240.0), (480, 480));
        assert!((fx - 0.5).abs() < 1e-9 && (fy - 0.5).abs() < 1e-9);
    }

    #[test]
    fn renders_every_preset() {
        let mut vals = Values::new();
        vals.insert("cpu_temp".into(), Some(55.0));
        vals.insert("gpu_temp".into(), Some(90.0));
        for (_, _, mods) in presets() {
            let mut spec = json!({"mode": "sensors", "metrics": ["cpu_temp", "gpu_temp", "cpu_load"]});
            if let Some(m) = mods {
                spec["modules"] = Value::Array(m);
            }
            let (pm, boxes) = render_overlay((480, 480), &spec, &vals, None, None);
            assert_eq!(pm.width(), 480);
            assert!(!boxes.is_empty());
            let out = compose(&draw::solid(480, 480, (5, 7, 12)), &pm, 0.0);
            assert_eq!(out.dimensions(), (480, 480));
        }
        let (_, boxes) = render_overlay((1920, 480), &json!({"metrics": ["cpu_temp"]}), &vals, None, None);
        assert_eq!(boxes.len(), 4);
    }
}
