//! Low-level drawing for the LCD: fonts, text with PIL-style anchors, arcs,
//! rounded bars and lines on a tiny-skia canvas.
//!
//! The Python version drew with PIL and smoothed rings by drawing at 4x and
//! shrinking.  tiny-skia anti-aliases every shape itself, so shapes here are
//! drawn once at their final size with the same geometry.

use ab_glyph::{Font as _, FontArc, GlyphId, OutlineCurve, ScaleFont as _};
use image::RgbImage;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

pub type Rgb = (u8, u8, u8);

// ---------------------------------------------------------------------------
// fonts

/// Font families the LCD can use.  "" is the default sans-serif.
pub const FONT_FAMILIES: &[(&str, &str)] = &[("", "Default (sans)"), ("jetbrains", "JetBrains Mono Nerd Font")];

fn font_files(family: &str) -> Option<(&'static str, &'static str)> {
    match family {
        "jetbrains" => Some(("JetBrainsMonoNerdFont-{style}.ttf", "JetBrainsMono Nerd Font")),
        _ => None,
    }
}

fn style_name(bold: bool, italic: bool) -> &'static str {
    match (bold, italic) {
        (false, false) => "Regular",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (true, true) => "BoldItalic",
    }
}

fn dejavu(bold: bool, italic: bool) -> &'static str {
    match (bold, italic) {
        (false, false) => "DejaVuSans.ttf",
        (true, false) => "DejaVuSans-Bold.ttf",
        (false, true) => "DejaVuSans-Oblique.ttf",
        (true, true) => "DejaVuSans-BoldOblique.ttf",
    }
}

fn fc_match(pattern: &str, want_family: Option<&str>) -> Option<PathBuf> {
    let bin = crate::sensors::which("fc-match")?;
    let out = crate::sensors::run_with_timeout(&bin, &["-f", "%{file}\n%{family}", pattern], std::time::Duration::from_secs(3))?;
    let (path, fam) = out.split_once('\n').unwrap_or((out.as_str(), ""));
    let path = PathBuf::from(path.trim());
    if path.as_os_str().is_empty() || !path.exists() {
        return None;
    }
    if let Some(want) = want_family {
        let norm = |s: &str| s.to_lowercase().replace(' ', "");
        if !norm(fam).contains(&norm(want)) {
            return None; // fontconfig fell back to some other family
        }
    }
    Some(path)
}

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("LCONNECT_FONT_DIRS")
        .map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect())
        .unwrap_or_default();
    let home = crate::config::home();
    dirs.push(home.join(".local/share/fonts"));
    dirs.push(home.join(".fonts"));
    for d in ["/usr/share/fonts", "/usr/local/share/fonts", "/run/current-system/sw/share/X11/fonts"] {
        dirs.push(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        // fonts installed "for me only", then the system ones
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(l).join(r"Microsoft\Windows\Fonts"));
        }
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        dirs.push(win.join("Fonts"));
        if let Some(exe) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("fonts"))) {
            dirs.push(exe);
        }
    }
    dirs
}

fn walk_find(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries.into_iter().filter(|p| p.is_dir()).find_map(|p| walk_find(&p, name, depth - 1))
}

fn find_file(name: &str) -> Option<PathBuf> {
    font_dirs().iter().filter(|d| d.is_dir()).find_map(|d| walk_find(d, name, 8))
}

pub fn font_path_uncached(bold: bool, italic: bool, family: &str) -> Option<PathBuf> {
    if !matches!(family, "" | "sans" | "default") {
        let (pattern, fc_name) = match font_files(family) {
            Some((p, n)) => (Some(p), n.to_string()),
            None => (None, family.to_string()),
        };
        let mut path = pattern.and_then(|p| find_file(&p.replace("{style}", style_name(bold, italic))));
        if path.is_none() {
            let words: Vec<&str> = [("Bold", bold), ("Italic", italic)].iter().filter(|(_, on)| *on).map(|(w, _)| *w).collect();
            let style = if words.is_empty() { "Regular".to_string() } else { words.join(" ") };
            path = fc_match(&format!("{fc_name}:style={style}"), Some(&fc_name));
        }
        if path.is_some() {
            return path;
        }
        log::warn!("LCD font {family:?} not found, using the default font");
    }
    let suffix = format!("{}{}", if bold { "_BOLD" } else { "" }, if italic { "_ITALIC" } else { "" });
    if let Ok(env) = std::env::var(format!("LCONNECT_FONT{suffix}")) {
        if Path::new(&env).exists() {
            return Some(PathBuf::from(env));
        }
    }
    let pattern = format!("sans-serif{}{}", if bold { ":bold" } else { "" }, if italic { ":italic" } else { "" });
    if let Some(p) = fc_match(&pattern, None) {
        return Some(p);
    }
    for d in ["/usr/share/fonts/truetype/dejavu", "/usr/share/fonts/TTF", "/usr/share/fonts/dejavu"] {
        let cand = Path::new(d).join(dejavu(bold, italic));
        if cand.exists() {
            return Some(cand);
        }
    }
    if let Some(p) = find_file(dejavu(bold, italic)) {
        return Some(p);
    }
    // Windows without the bundled fonts folder: Segoe UI is always there
    if cfg!(windows) {
        let seg = match (bold, italic) {
            (false, false) => "segoeui.ttf",
            (true, false) => "segoeuib.ttf",
            (false, true) => "segoeuii.ttf",
            (true, true) => "segoeuiz.ttf",
        };
        if let Some(p) = find_file(seg) {
            return Some(p);
        }
    }
    if italic {
        return font_path_uncached(bold, false, "");
    }
    None
}

type FontKey = (bool, bool, String);

fn face_cache() -> &'static Mutex<HashMap<FontKey, Option<FontArc>>> {
    static CACHE: OnceLock<Mutex<HashMap<FontKey, Option<FontArc>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The font file for a style and family, loaded once.
pub fn face(bold: bool, italic: bool, family: &str) -> Option<FontArc> {
    let key = (bold, italic, family.to_string());
    if let Some(f) = face_cache().lock().get(&key) {
        return f.clone();
    }
    let loaded = font_path_uncached(bold, italic, family).and_then(|p| {
        let data = std::fs::read(&p).ok()?;
        match FontArc::try_from_vec(data) {
            Ok(f) => Some(f),
            Err(e) => {
                log::warn!("cannot load font {}: {e}", p.display());
                None
            }
        }
    });
    face_cache().lock().insert(key, loaded.clone());
    loaded
}

/// A font at a pixel size (the em size, as PIL's ImageFont.truetype uses it).
#[derive(Clone)]
pub struct Font {
    face: Option<FontArc>,
    pub size: f32,
    scale: f32, // font units -> pixels
}

impl Font {
    pub fn new(size: f32, bold: bool, italic: bool, family: &str) -> Self {
        let size = size.max(1.0);
        let face = face(bold, italic, family);
        let scale = face.as_ref().map(|f| size / f.units_per_em().unwrap_or(1000.0)).unwrap_or(1.0);
        Font { face, size, scale }
    }

    /// (ascent, descent) in whole pixels, both positive, like PIL's getmetrics().
    pub fn metrics(&self) -> (f32, f32) {
        match &self.face {
            Some(f) => ((f.ascent_unscaled() * self.scale).round(), (-f.descent_unscaled() * self.scale).round()),
            None => ((self.size * 0.8).round(), (self.size * 0.2).round()),
        }
    }

    pub fn line_height(&self) -> f32 {
        let (a, d) = self.metrics();
        a + d
    }

    fn glyphs(&self, text: &str) -> Vec<(GlyphId, f32)> {
        let mut out = Vec::new();
        let Some(f) = &self.face else { return out };
        let sf = f.as_scaled(self.px_scale());
        let mut x = 0.0;
        let mut prev: Option<GlyphId> = None;
        for ch in text.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            out.push((id, x));
            x += sf.h_advance(id);
            prev = Some(id);
        }
        out
    }

    fn px_scale(&self) -> ab_glyph::PxScale {
        match &self.face {
            Some(f) => ab_glyph::PxScale::from(self.scale * f.height_unscaled()),
            None => ab_glyph::PxScale::from(self.size),
        }
    }

    /// Advance width of the text, like PIL's getlength().
    pub fn length(&self, text: &str) -> f32 {
        let Some(f) = &self.face else { return text.chars().count() as f32 * self.size * 0.6 };
        let sf = f.as_scaled(self.px_scale());
        let g = self.glyphs(text);
        g.last().map(|(id, x)| x + sf.h_advance(*id)).unwrap_or(0.0)
    }

    /// Ink top of the text relative to its baseline (negative = above), like
    /// PIL's getbbox(text, anchor="ls")[1].
    pub fn ink_top(&self, text: &str) -> f32 {
        let Some(f) = &self.face else { return -self.size * 0.7 };
        let mut top = 0.0f32;
        for (id, _) in self.glyphs(text) {
            if let Some(o) = f.outline(id) {
                top = top.min(-o.bounds.max.y.max(o.bounds.min.y) * self.scale);
            }
        }
        top.floor()
    }

    /// The glyph outlines of `text` with its pen origin (left end of the baseline) at (x, y).
    pub fn path(&self, text: &str, x: f32, y: f32) -> Option<tiny_skia::Path> {
        let f = self.face.as_ref()?;
        let s = self.scale;
        let mut pb = PathBuilder::new();
        for (id, gx) in self.glyphs(text) {
            let Some(o) = f.outline(id) else { continue };
            let pt = |p: ab_glyph::Point| (x + gx + p.x * s, y - p.y * s);
            let mut last: Option<(f32, f32)> = None;
            for c in &o.curves {
                let (start, end) = match c {
                    OutlineCurve::Line(a, b) => (*a, *b),
                    OutlineCurve::Quad(a, _, b) => (*a, *b),
                    OutlineCurve::Cubic(a, _, _, b) => (*a, *b),
                };
                let st = pt(start);
                if last.map(|l| (l.0 - st.0).abs() > 1e-3 || (l.1 - st.1).abs() > 1e-3).unwrap_or(true) {
                    if last.is_some() {
                        pb.close();
                    }
                    pb.move_to(st.0, st.1);
                }
                match c {
                    OutlineCurve::Line(_, b) => {
                        let b = pt(*b);
                        pb.line_to(b.0, b.1)
                    }
                    OutlineCurve::Quad(_, c1, b) => {
                        let (c1, b) = (pt(*c1), pt(*b));
                        pb.quad_to(c1.0, c1.1, b.0, b.1)
                    }
                    OutlineCurve::Cubic(_, c1, c2, b) => {
                        let (c1, c2, b) = (pt(*c1), pt(*c2), pt(*b));
                        pb.cubic_to(c1.0, c1.1, c2.0, c2.1, b.0, b.1)
                    }
                }
                last = Some(pt(end));
            }
            if last.is_some() {
                pb.close();
            }
        }
        pb.finish()
    }

    /// Baseline origin for drawing `text` so that `anchor` (PIL's two-letter
    /// anchors: l/m/r then a/t/m/s/b/d) lands on (x, y).
    pub fn origin(&self, text: &str, x: f32, y: f32, anchor: &str) -> (f32, f32) {
        let mut a = anchor.chars();
        let h = a.next().unwrap_or('l');
        let v = a.next().unwrap_or('a');
        let w = self.length(text);
        let ox = match h {
            'm' => x - w / 2.0,
            'r' => x - w,
            _ => x,
        };
        let (asc, desc) = self.metrics();
        let oy = match v {
            'a' => y + asc,
            'm' => y + (asc - desc) / 2.0,
            's' => y,
            'b' | 'd' => y - desc,
            't' => y - self.ink_top(text),
            _ => y + asc,
        };
        (ox, oy)
    }
}

pub fn paint(c: Rgb) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, 255);
    p.anti_alias = true;
    p
}

/// Draw text like PIL's ImageDraw.text(xy, text, font, fill, anchor,
/// stroke_width, stroke_fill): the stroke is drawn around the glyphs first.
pub fn text(pm: &mut Pixmap, x: f32, y: f32, s: &str, font: &Font, fill: Rgb, anchor: &str, stroke: f32, stroke_fill: Rgb) {
    let (ox, oy) = font.origin(s, x, y, anchor);
    let Some(path) = font.path(s, ox, oy) else { return };
    if stroke > 0.0 {
        let st = Stroke { width: stroke * 2.0, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
        pm.stroke_path(&path, &paint(stroke_fill), &st, Transform::identity(), None);
    }
    pm.fill_path(&path, &paint(fill), FillRule::Winding, Transform::identity(), None);
}

/// PIL's arc(box, start, end, width): the band of `width` pixels inside the
/// circle that fills the box, from `start` to `end` degrees (clockwise from 3 o'clock).
/// `round`: pill-shaped ends instead of square ones.
#[allow(clippy::too_many_arguments)]
pub fn arc(pm: &mut Pixmap, x0: f32, y0: f32, d: f32, start: f32, end: f32, width: f32, color: Rgb, round: bool) {
    if end <= start || width <= 0.0 {
        return;
    }
    let r = d / 2.0 - width / 2.0;
    let (cx, cy) = (x0 + d / 2.0, y0 + d / 2.0);
    let steps = ((end - start) * 2.0).ceil().max(2.0) as usize;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = (start + (end - start) * i as f32 / steps as f32).to_radians();
        let (px, py) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            pb.move_to(px, py)
        } else {
            pb.line_to(px, py)
        }
    }
    if let Some(path) = pb.finish() {
        let st = Stroke { width, line_cap: if round { LineCap::Round } else { LineCap::Butt }, ..Default::default() };
        pm.stroke_path(&path, &paint(color), &st, Transform::identity(), None);
    }
}

pub fn line(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Rgb) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let st = Stroke { width: width.max(1.0), line_cap: LineCap::Butt, ..Default::default() };
        pm.stroke_path(&path, &paint(color), &st, Transform::identity(), None);
    }
}

pub fn circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Rgb) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r.max(0.5)) {
        pm.fill_path(&path, &paint(color), FillRule::Winding, Transform::identity(), None);
    }
}

/// Filled rectangle covering [x0, x1) x [y0, y1) with corner radius r.
pub fn rounded_rect(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, color: Rgb) {
    let (w, h) = (x1 - x0, y1 - y0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
    if let Some(path) = pb.finish() {
        pm.fill_path(&path, &paint(color), FillRule::Winding, Transform::identity(), None);
    }
}

pub fn rect(pm: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, color: Rgb) {
    if let Some(r) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) {
        let mut p = paint(color);
        p.anti_alias = false;
        pm.fill_rect(r, &p, Transform::identity(), None);
    }
}

// ---------------------------------------------------------------------------
// conversions between image::RgbImage and tiny-skia canvases

pub fn new_canvas(w: u32, h: u32) -> Pixmap {
    Pixmap::new(w.max(1), h.max(1)).expect("canvas size")
}

pub fn to_pixmap(img: &RgbImage) -> Pixmap {
    let mut pm = new_canvas(img.width(), img.height());
    for (dst, src) in pm.data_mut().chunks_exact_mut(4).zip(img.as_raw().chunks_exact(3)) {
        dst[..3].copy_from_slice(src);
        dst[3] = 255;
    }
    pm
}

/// An opaque canvas back to RGB (alpha is ignored; call on composited canvases).
pub fn to_rgb(pm: &Pixmap) -> RgbImage {
    let mut out = Vec::with_capacity((pm.width() * pm.height() * 3) as usize);
    for px in pm.pixels() {
        let c = px.demultiply();
        out.extend_from_slice(&[c.red(), c.green(), c.blue()]);
    }
    RgbImage::from_raw(pm.width(), pm.height(), out).expect("rgb buffer")
}

pub fn solid(w: u32, h: u32, c: Rgb) -> RgbImage {
    RgbImage::from_pixel(w, h, image::Rgb([c.0, c.1, c.2]))
}

/// Lay a transparent overlay over an opaque background.
pub fn over(background: &RgbImage, overlay: &Pixmap) -> RgbImage {
    let mut pm = to_pixmap(background);
    pm.draw_pixmap(0, 0, overlay.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    to_rgb(&pm)
}

/// The app icon (packaging/lconnect.svg) as straight-alpha RGBA, `size` x `size`,
/// drawn with tiny-skia so no image file is needed (window icon and Windows tray icon).
pub fn app_icon_rgba(size: u32) -> Option<Vec<u8>> {
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke as SkStroke, Transform};
    let k = size as f32 / 64.0;
    let mut pm = Pixmap::new(size, size)?;
    let paint = |r: u8, g: u8, b: u8, a: f32| {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba8(r, g, b, (a * 255.0) as u8));
        p.anti_alias = true;
        p
    };
    let rr = {
        let (w, r) = (64.0 * k, 14.0 * k);
        let mut pb = PathBuilder::new();
        pb.move_to(r, 0.0);
        pb.line_to(w - r, 0.0);
        pb.quad_to(w, 0.0, w, r);
        pb.line_to(w, w - r);
        pb.quad_to(w, w, w - r, w);
        pb.line_to(r, w);
        pb.quad_to(0.0, w, 0.0, w - r);
        pb.line_to(0.0, r);
        pb.quad_to(0.0, 0.0, r, 0.0);
        pb.close();
        pb.finish()?
    };
    pm.fill_path(&rr, &paint(0x0d, 0x11, 0x17, 1.0), FillRule::Winding, Transform::identity(), None);
    let ring = PathBuilder::from_circle(32.0 * k, 32.0 * k, 20.0 * k)?;
    let st = SkStroke { width: 5.0 * k, ..Default::default() };
    pm.stroke_path(&ring, &paint(0, 0xd1, 0xff, 1.0), &st, Transform::identity(), None);
    // three wedges of radius 18 between the given angles (degrees, clockwise from 12 o'clock)
    for (a0, a1, alpha) in [(0.0f32, 56.3f32, 0.9f32), (121.0, 186.4, 0.6), (237.0, 303.0, 0.35)] {
        let mut pb = PathBuilder::new();
        pb.move_to(32.0 * k, 32.0 * k);
        let steps = 16;
        for i in 0..=steps {
            let a = (a0 + (a1 - a0) * i as f32 / steps as f32).to_radians();
            pb.line_to((32.0 + 18.0 * a.sin()) * k, (32.0 - 18.0 * a.cos()) * k);
        }
        pb.close();
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(0, 0xd1, 0xff, alpha), FillRule::Winding, Transform::identity(), None);
        }
    }
    let dot = PathBuilder::from_circle(32.0 * k, 32.0 * k, 5.0 * k)?;
    pm.fill_path(&dot, &paint(255, 255, 255, 1.0), FillRule::Winding, Transform::identity(), None);
    // tiny-skia stores premultiplied RGBA; callers want straight alpha
    let rgba: Vec<u8> = pm.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect();
    Some(rgba)
}
