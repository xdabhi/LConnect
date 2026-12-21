//! LCD content: sensor dashboards, clock, still images, GIFs and video.
//! Everything is drawn on a logical canvas in the orientation the user sees
//! and rotated to the panel's native orientation at the end.

use crate::config::{expand_user, Get};
use crate::draw::{self, Font, Rgb};
use crate::layout::{self, color, hex, Values};
use chrono::{DateTime, Local};
use image::{imageops, AnimationDecoder, DynamicImage, ImageDecoder, ImageReader, RgbImage, RgbaImage};
use serde_json::Value;
use std::io::Read;
use std::process::{Child, Stdio};
use tiny_skia::Pixmap;

pub const MODES: &[(&str, &str)] = &[
    ("sensors", "Sensor dashboard"),
    ("clock", "Clock"),
    ("image", "Image"),
    ("gif", "Animated GIF"),
    ("video", "Video (needs ffmpeg)"),
    ("text", "Text"),
    ("off", "Off (black)"),
];

pub fn logical_size(native: (u32, u32), rotation: i64) -> (u32, u32) {
    if rotation == 90 || rotation == 270 {
        (native.1, native.0)
    } else {
        native
    }
}

/// Rotate a logical-orientation image back to the panel's native orientation
/// (PIL's transpose(ROTATE_n): counter-clockwise).
pub fn to_native(img: RgbImage, rotation: i64) -> RgbImage {
    match rotation {
        90 => imageops::rotate270(&img),
        180 => imageops::rotate180(&img),
        270 => imageops::rotate90(&img),
        _ => img,
    }
}

fn bg_value(spec: &Value, default: &str) -> Rgb {
    color(spec.get("background").unwrap_or(&Value::Null), hex(default))
}

/// Open a picture with its EXIF rotation applied.
pub fn open_image(path: &str) -> anyhow::Result<DynamicImage> {
    let mut dec = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec)?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img)
}

/// Scale to cover the screen (crop overflow), keeping aspect ratio, over `bg`.
pub fn fit(img: &DynamicImage, size: (u32, u32), bg: Rgb) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = size;
    let (iw, ih) = (rgba.width().max(1) as f64, rgba.height().max(1) as f64);
    // crop the source to the target aspect ratio, centred, then scale
    let target = w as f64 / h as f64;
    let (cw, ch) = if iw / ih > target { (ih * target, ih) } else { (iw, iw / target) };
    let (cx, cy) = (((iw - cw) / 2.0).round() as u32, ((ih - ch) / 2.0).round() as u32);
    let cropped = imageops::crop_imm(&rgba, cx, cy, (cw.round() as u32).max(1), (ch.round() as u32).max(1)).to_image();
    let scaled: RgbaImage = imageops::resize(&cropped, w, h, imageops::FilterType::Lanczos3);
    let mut out = draw::solid(w, h, bg);
    for (o, s) in out.pixels_mut().zip(scaled.pixels()) {
        let a = s[3] as u32;
        for i in 0..3 {
            o[i] = ((s[i] as u32 * a + o[i] as u32 * (255 - a) + 127) / 255) as u8;
        }
    }
    out
}

/// Sensor dashboard: the spec's modules over `background` or its solid colour.
pub fn render_dashboard(size: (u32, u32), spec: &Value, values: &Values, now: Option<DateTime<Local>>, background: Option<&RgbImage>) -> RgbImage {
    let (bg, dim) = match background {
        Some(b) => (b.clone(), spec.f_or("bg_dim", 0.0)),
        None => (draw::solid(size.0, size.1, bg_value(spec, "#05070c")), 0.0),
    };
    let ground = layout::dimmed(&bg, dim);
    let (overlay, _) = layout::render_overlay(size, spec, values, now, Some(&ground));
    layout::compose(&ground, &overlay, 0.0)
}

pub fn render_clock(size: (u32, u32), spec: &Value) -> RgbImage {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let accent = color(spec.get("accent").unwrap_or(&Value::Null), hex("#00d1ff"));
    let mut pm = draw::to_pixmap(&draw::solid(size.0, size.1, bg_value(spec, "#05070c")));
    let now = Local::now();
    if w <= h * 1.4 {
        let r = w.min(h) * 0.42;
        let (cx, cy) = (w / 2.0, h / 2.0);
        layout::clock_face(&mut pm, cx, cy, r, r * 2.0, &now, (255, 255, 255), accent, Some([4.0, 2.0, 10.0, 7.0, 3.0]));
        draw::circle(&mut pm, cx, cy, 9.0, accent);
    } else {
        let big = Font::new((h * 0.42).floor(), true, false, "");
        let small = Font::new((h * 0.10).floor(), false, false, "");
        draw::text(&mut pm, w / 2.0, h * 0.45, &now.format("%H:%M:%S").to_string(), &big, (255, 255, 255), "mm", 0.0, (0, 0, 0));
        draw::text(&mut pm, w / 2.0, h * 0.82, &now.format("%A, %d %B %Y").to_string(), &small, accent, "mm", 0.0, (0, 0, 0));
    }
    draw::to_rgb(&pm)
}

pub fn render_text(size: (u32, u32), spec: &Value) -> RgbImage {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let mut pm = draw::to_pixmap(&draw::solid(size.0, size.1, bg_value(spec, "#05070c")));
    let text = spec.s_or("text", "LConnect").to_string();
    let mut fs = (h * 0.3).floor();
    while fs > 10.0 && Font::new(fs, true, false, "").length(&text) > w * 0.9 {
        fs -= 4.0;
    }
    let accent = color(spec.get("accent").unwrap_or(&Value::Null), (255, 255, 255));
    draw::text(&mut pm, w / 2.0, h / 2.0, &text, &Font::new(fs, true, false, ""), accent, "mm", 0.0, (0, 0, 0));
    draw::to_rgb(&pm)
}

/// Produces (logical image, seconds until next frame).
pub trait Source: Send {
    fn next(&mut self, values: &Values) -> anyhow::Result<(RgbImage, f64)>;
    fn close(&mut self) {}
}

pub struct StaticSource(pub RgbImage);

impl Source for StaticSource {
    fn next(&mut self, _: &Values) -> anyhow::Result<(RgbImage, f64)> {
        Ok((self.0.clone(), 5.0))
    }
}

pub struct ClockSource {
    size: (u32, u32),
    spec: Value,
}

impl Source for ClockSource {
    fn next(&mut self, _: &Values) -> anyhow::Result<(RgbImage, f64)> {
        Ok((render_clock(self.size, &self.spec), layout::seconds_to_next_tick()))
    }
}

pub struct GifSource {
    frames: Vec<(RgbImage, f64)>,
    i: usize,
}

impl GifSource {
    pub fn new(path: &str, size: (u32, u32)) -> anyhow::Result<Self> {
        let file = std::io::BufReader::new(std::fs::File::open(path)?);
        let dec = image::codecs::gif::GifDecoder::new(file)?;
        let mut frames = Vec::new();
        for fr in dec.into_frames() {
            let fr = fr?;
            let (num, den) = fr.delay().numer_denom_ms();
            let ms = if den == 0 { 0.0 } else { num as f64 / den as f64 };
            let dur = (if ms > 0.0 { ms } else { 100.0 } / 1000.0).max(0.02);
            frames.push((fit(&DynamicImage::ImageRgba8(fr.into_buffer()), size, (0, 0, 0)), dur));
            if frames.len() >= 600 {
                break;
            }
        }
        if frames.is_empty() {
            anyhow::bail!("{path}: no frames");
        }
        Ok(GifSource { frames, i: 0 })
    }
}

impl Source for GifSource {
    fn next(&mut self, _: &Values) -> anyhow::Result<(RgbImage, f64)> {
        let (img, dur) = &self.frames[self.i % self.frames.len()];
        self.i += 1;
        Ok((img.clone(), *dur))
    }
}

pub struct VideoSource {
    ffmpeg: std::path::PathBuf,
    /// 0-100: lifts the video's brightness (ffmpeg eq gamma) for dark clips.
    boost: f64,
    path: String,
    size: (u32, u32),
    fps: u32,
    proc: Option<Child>,
}

impl VideoSource {
    pub fn new(path: &str, size: (u32, u32), fps: i64) -> anyhow::Result<Self> {
        let Some(ffmpeg) = crate::platform::find_tool("ffmpeg") else {
            if cfg!(windows) {
                anyhow::bail!("video needs ffmpeg: run `winget install Gyan.FFmpeg`, or put ffmpeg.exe next to lconnect.exe");
            }
            anyhow::bail!("ffmpeg is not installed; video playback needs it");
        };
        Ok(VideoSource { ffmpeg, boost: 0.0, path: path.into(), size, fps: fps.clamp(1, 60) as u32, proc: None })
    }

    /// Brighten the video: 0 = as recorded, 100 = strongest.
    pub fn boost(mut self, pct: f64) -> Self {
        self.boost = pct.clamp(0.0, 100.0);
        self
    }

    fn filters(&self) -> String {
        let (w, h) = self.size;
        let mut vf = format!("fps={},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}", self.fps);
        if self.boost > 0.0 {
            let k = self.boost / 100.0;
            // gamma lifts the dark and middle tones without clipping the highlights
            vf.push_str(&format!(",eq=gamma={:.2}:brightness={:.3}:saturation={:.2}", 1.0 + k * 1.2, k * 0.04, 1.0 + k * 0.15));
        }
        vf
    }

    fn start(&mut self) -> anyhow::Result<()> {
        let vf = self.filters();
        let child = crate::platform::command(&self.ffmpeg)
            .args(["-loglevel", "error", "-nostdin", "-i", &self.path, "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        self.proc = Some(child);
        Ok(())
    }
}

impl Source for VideoSource {
    fn next(&mut self, _: &Values) -> anyhow::Result<(RgbImage, f64)> {
        let need = (self.size.0 * self.size.1 * 3) as usize;
        for _ in 0..2 {
            if self.proc.is_none() {
                self.start()?;
            }
            let mut buf = vec![0u8; need];
            let ok = self.proc.as_mut().and_then(|p| p.stdout.as_mut()).map(|out| out.read_exact(&mut buf).is_ok()).unwrap_or(false);
            if ok {
                let img = RgbImage::from_raw(self.size.0, self.size.1, buf).expect("frame size");
                return Ok((img, 1.0 / self.fps as f64));
            }
            self.close(); // end of file: loop
        }
        anyhow::bail!("cannot decode video {}", self.path)
    }

    fn close(&mut self) {
        if let Some(mut p) = self.proc.take() {
            let _ = p.kill();
            let _ = p.wait();
        }
    }
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        self.close();
    }
}

/// Screen mode "sensors": modules over a solid colour, an image, a GIF or a
/// video.  The module layer is redrawn only when a value or the clock changes.
pub struct DashboardSource {
    size: (u32, u32),
    spec: Value,
    kind: &'static str,
    dim: f64,
    bg: Option<Box<dyn Source>>,
    plain: RgbImage,
    clock: bool,
    key: Option<String>,
    overlay: Option<Pixmap>,
    ground: Option<RgbImage>,
}

impl DashboardSource {
    pub fn new(size: (u32, u32), spec: &Value) -> anyhow::Result<Self> {
        let bg_color = bg_value(spec, "#05070c");
        let path = expand_user(spec.s("bg_path").unwrap_or("")).to_string_lossy().to_string();
        let path = if spec.s("bg_path").unwrap_or("").is_empty() { String::new() } else { path };
        let kind = layout::background_kind(&path);
        let dim = if kind.is_empty() { 0.0 } else { spec.f_or("bg_dim", 0.0) };
        let mut ground = None;
        let bg: Option<Box<dyn Source>> = match kind {
            "image" => {
                let img = fit(&open_image(&path)?, size, bg_color);
                ground = Some(layout::dimmed(&img, dim));
                Some(Box::new(StaticSource(img)))
            }
            "gif" => Some(Box::new(GifSource::new(&path, size)?)),
            "video" => Some(Box::new(VideoSource::new(&path, size, spec.f_or("fps", 24.0) as i64)?.boost(spec.f_or("video_boost", 0.0)))),
            _ => None,
        };
        Ok(DashboardSource {
            size,
            spec: spec.clone(),
            kind,
            dim,
            bg,
            plain: draw::solid(size.0, size.1, bg_color),
            clock: layout::has_clock(spec, size),
            key: None,
            overlay: None,
            ground,
        })
    }

    fn overlay(&mut self, values: &Values) -> &Pixmap {
        let now = Local::now();
        let key = layout::overlay_key(&self.spec, self.size, values, &now);
        if self.key.as_deref() != Some(key.as_str()) || self.overlay.is_none() {
            let (pm, _) = layout::render_overlay(self.size, &self.spec, values, Some(now), self.ground.as_ref());
            self.overlay = Some(pm);
            self.key = Some(key);
        }
        self.overlay.as_ref().unwrap()
    }
}

impl Source for DashboardSource {
    fn next(&mut self, values: &Values) -> anyhow::Result<(RgbImage, f64)> {
        let idle = if self.clock { layout::seconds_to_next_tick() } else { 1.0 };
        let (bg, delay) = match self.bg.as_mut() {
            None => (self.plain.clone(), idle),
            Some(src) => {
                let (bg, mut delay) = src.next(values)?;
                if self.kind == "image" {
                    delay = idle;
                }
                if self.ground.is_none() {
                    self.ground = Some(layout::dimmed(&bg, self.dim));
                    self.overlay = None;
                }
                (bg, delay)
            }
        };
        let dim = self.dim;
        let overlay = self.overlay(values).clone();
        Ok((layout::compose(&bg, &overlay, dim), delay.min(1.0)))
    }

    fn close(&mut self) {
        if let Some(b) = self.bg.as_mut() {
            b.close();
        }
    }
}

pub fn make_source(spec: &Value, size: (u32, u32)) -> anyhow::Result<Box<dyn Source>> {
    let mode = spec.s_or("mode", "sensors");
    let raw = spec.s("path").unwrap_or("");
    let path = if raw.is_empty() { String::new() } else { expand_user(raw).to_string_lossy().to_string() };
    let bg = bg_value(spec, "#000000");
    Ok(match mode {
        "sensors" => Box::new(DashboardSource::new(size, spec)?),
        "clock" => Box::new(ClockSource { size, spec: spec.clone() }),
        "text" => Box::new(StaticSource(render_text(size, spec))),
        "image" if !path.is_empty() => Box::new(StaticSource(fit(&open_image(&path)?, size, bg))),
        "gif" if !path.is_empty() => Box::new(GifSource::new(&path, size)?),
        "video" if !path.is_empty() => Box::new(VideoSource::new(&path, size, spec.f_or("fps", 24.0) as i64)?.boost(spec.f_or("video_boost", 0.0))),
        _ => Box::new(StaticSource(draw::solid(size.0, size.1, (0, 0, 0)))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_boost_filter() {
        let v = VideoSource { ffmpeg: "ffmpeg".into(), boost: 0.0, path: "x".into(), size: (480, 480), fps: 24, proc: None };
        assert!(!v.filters().contains("eq="));
        let v = v.boost(50.0);
        assert!(v.filters().ends_with(",eq=gamma=1.60:brightness=0.020:saturation=1.07"), "{}", v.filters());
    }
    use serde_json::json;

    #[test]
    fn sizes_and_rotation() {
        assert_eq!(logical_size((1920, 480), 90), (480, 1920));
        let img = draw::solid(4, 2, (1, 2, 3));
        assert_eq!(to_native(img.clone(), 90).dimensions(), (2, 4));
        assert_eq!(to_native(img, 180).dimensions(), (4, 2));
    }

    #[test]
    fn sources_render() {
        let vals = Values::new();
        for mode in ["sensors", "clock", "text", "off"] {
            let mut s = make_source(&json!({"mode": mode, "text": "Hi"}), (480, 480)).unwrap();
            let (img, delay) = s.next(&vals).unwrap();
            assert_eq!(img.dimensions(), (480, 480));
            assert!(delay > 0.0);
        }
        let wide = render_clock((1920, 480), &json!({}));
        assert_eq!(wide.dimensions(), (1920, 480));
    }

    #[test]
    fn fit_covers() {
        let img = DynamicImage::ImageRgb8(draw::solid(200, 100, (200, 0, 0)));
        let out = fit(&img, (50, 50), (0, 0, 0));
        assert_eq!(out.dimensions(), (50, 50));
        assert_eq!(out.get_pixel(25, 25).0, [200, 0, 0]);
    }
}
