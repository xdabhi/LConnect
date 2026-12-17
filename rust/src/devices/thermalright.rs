//! Thermalright digital LED devices (USB 0416:8001), driven the way TRCC does.
//!
//! The wire format follows the protocol notes of the open-source TRCC Linux port
//! (github.com/Lexonight1/thermalright-trcc-linux, doc/PROTOCOL_USBLED.md).
//!
//! ```text
//! handshake  64 bytes: DA DB DC DD, 8 x 00, 01, zero padding
//!            reply: [4] = SUB, [5] = PM (product model)
//! frame      20-byte header: DA DB DC DD, 8 x 00, 02, 00 00 00,
//!            payload length (uint16 LE), 00 00
//!            then one R,G,B triple per LED (each channel x 0.4),
//!            sent as 64-byte reports, the last one zero-padded
//! ```
//!
//! The firmware answers the handshake only once per power cycle, so a good reply
//! is cached on disk and reused. Frames need about 30 ms between them.

use crate::config::{expand_user, Get};
use crate::devices::wireless::Rgb;
use crate::sensors::Readings;
use crate::usbio::{UsbBulk, UsbResult};
use parking_lot::Mutex;
use rusb::{Device, GlobalContext};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const MAGIC: [u8; 4] = [0xDA, 0xDB, 0xDC, 0xDD];
const CMD_INIT: u8 = 1;
const CMD_DATA: u8 = 2;
pub const REPORT_SIZE: usize = 64;
const HEADER_SIZE: usize = 20;
const WIRE_SCALE: f64 = 0.4;
const FRAME_GAP: Duration = Duration::from_millis(30);
pub const EP_OUT: u8 = 0x02;
pub const EP_IN: u8 = 0x81;

pub const MC3_PM: u8 = 128;
pub const MC3_LED_COUNT: usize = 31;
pub const IND_DEGREE: usize = 0;
pub const IND_MT: usize = 1;
pub const IND_G: usize = 2;

/// Each digit's LEDs in segment order a..g.
pub fn mc3_digit(d: usize) -> [usize; 7] {
    let s = 3 + 7 * d;
    [s, s + 1, s + 2, s + 3, s + 4, s + 5, s + 6]
}

/// Physical (wire) LED i shows logical LED MC3_WIRE_ORDER[i].
pub const MC3_WIRE_ORDER: [usize; 31] = [2, 1, 26, 27, 28, 30, 25, 24, 0, 29, 19, 20, 21, 23, 18, 17, 22, 12, 13, 14, 16, 11, 10, 15, 5, 6, 7, 9, 4, 3, 8];

/// Colour groups: one per digit, then the three indicators.
pub fn mc3_groups() -> Vec<Vec<usize>> {
    let mut g: Vec<Vec<usize>> = (0..4).map(|d| mc3_digit(d).to_vec()).collect();
    g.push(vec![IND_DEGREE, IND_MT, IND_G]);
    g
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Model {
    pub key: &'static str,
    pub name: &'static str,
    pub led_count: usize,
}

pub const MC3: Model = Model { key: "mc3", name: "MC-3 Digital", led_count: MC3_LED_COUNT };

pub fn model_by_pm(pm: u8) -> Option<Model> {
    (pm == MC3_PM).then_some(MC3)
}
pub fn model_by_key(k: &str) -> Option<Model> {
    (k == "mc3").then_some(MC3)
}

pub fn glyph(c: char) -> &'static str {
    match c {
        '0' => "abcdef",
        '1' => "bc",
        '2' => "abdeg",
        '3' => "abcdg",
        '4' => "bcfg",
        '5' => "acdfg",
        '6' => "acdefg",
        '7' => "abc",
        '8' => "abcdefg",
        '9' => "abcdfg",
        'C' => "adef",
        'F' => "aefg",
        '-' => "g",
        _ => "",
    }
}
pub const SEGMENT_ORDER: &str = "abcdefg";
pub const DISPLAY_SOURCES: [&str; 3] = ["temp", "speed", "used"];
pub const MODES: &[(&str, &str)] = &[
    ("sync", "Follow LConnect lighting"),
    ("static", "Monochrome"),
    ("breathing", "Monochrome breathe"),
    ("color_cycle", "Color cycle"),
    ("rainbow", "Rainbow"),
    ("temperature", "According to temperature"),
    ("load", "According to load"),
    ("off", "Off"),
];
pub const PRESET_COLORS: [&str; 8] = ["#ff002a", "#ff6e00", "#ffff00", "#00ff00", "#00ffff", "#005bff", "#d600ff", "#ffffff"];
const LINKED_SCALE: [(f64, Rgb); 5] = [(30.0, (0, 255, 255)), (50.0, (0, 255, 0)), (70.0, (255, 255, 0)), (90.0, (255, 110, 0)), (f64::INFINITY, (255, 0, 0))];

pub fn default_spec() -> Value {
    json!({
        "mode": "sync",
        "color": "#ffffff",
        "brightness": 100,
        "display": "temp",
        "circulate": false,
        "interval": 2,
        "unit": "C",
        "model": "auto",
    })
}

pub fn spec_for(cfg: &Value, dev_id: &str) -> Value {
    let mut out = default_spec();
    let tr = cfg.get("thermalright");
    for key in ["*", dev_id] {
        if let Some(Value::Object(m)) = tr.and_then(|t| t.get(key)) {
            for (k, v) in m {
                out[k] = v.clone();
            }
        }
    }
    out
}

pub fn init_packet() -> [u8; REPORT_SIZE] {
    let mut p = [0u8; REPORT_SIZE];
    p[..4].copy_from_slice(&MAGIC);
    p[12] = CMD_INIT;
    p
}

/// (pm, sub) from a handshake reply.
pub fn parse_handshake(reply: Option<&[u8]>) -> Option<(u8, u8)> {
    let r = reply?;
    if r.len() < 13 || r[..4] != MAGIC || r[12] != CMD_INIT {
        return None;
    }
    Some((r[5], r[4]))
}

pub fn to_wire_order(colors: &[Rgb]) -> Vec<Rgb> {
    if colors.len() != MC3_WIRE_ORDER.len() {
        return colors.to_vec();
    }
    MC3_WIRE_ORDER.iter().map(|&i| colors[i]).collect()
}

pub fn frame_packet(colors: &[Rgb]) -> Vec<u8> {
    let mut out = vec![0u8; HEADER_SIZE];
    out[..4].copy_from_slice(&MAGIC);
    out[12] = CMD_DATA;
    let len = (colors.len() * 3) as u16;
    out[16..18].copy_from_slice(&len.to_le_bytes());
    for &(r, g, b) in colors {
        for c in [r, g, b] {
            out.push((c as f64 * WIRE_SCALE) as u8);
        }
    }
    out
}

pub fn reports(packet: &[u8]) -> Vec<[u8; REPORT_SIZE]> {
    packet
        .chunks(REPORT_SIZE)
        .map(|c| {
            let mut r = [0u8; REPORT_SIZE];
            r[..c.len()].copy_from_slice(c);
            r
        })
        .collect()
}

fn put(text: &str, mask: &mut [bool]) {
    let chars: Vec<char> = text.chars().collect();
    let tail: Vec<char> = chars[chars.len().saturating_sub(4)..].to_vec();
    let mut padded = vec![' '; 4 - tail.len()];
    padded.extend(tail);
    for (d, ch) in padded.into_iter().enumerate() {
        let leds = mc3_digit(d);
        for seg in glyph(ch).chars() {
            mask[leds[SEGMENT_ORDER.find(seg).unwrap()]] = true;
        }
    }
}

pub fn display_source(spec: &Value, t: f64) -> &'static str {
    if spec.b("circulate") {
        let interval = spec.f("interval").filter(|v| *v != 0.0).unwrap_or(2.0).max(1.0);
        return DISPLAY_SOURCES[((t / interval).floor() as i64).rem_euclid(3) as usize];
    }
    let src = spec.s("display").unwrap_or("temp");
    DISPLAY_SOURCES.iter().find(|s| **s == src).copied().unwrap_or("temp")
}

/// Which of the MC-3's 31 LEDs are lit for one reading.
pub fn display_mask(source: &str, values: &Readings, unit: &str) -> Vec<bool> {
    let mut mask = vec![false; MC3_LED_COUNT];
    match source {
        "temp" => {
            let unit = if unit.eq_ignore_ascii_case("F") { "F" } else { "C" };
            let digits = match values.get("mem_temp") {
                None => " --".to_string(),
                Some(&v) => {
                    let v = if unit == "F" { v * 9.0 / 5.0 + 32.0 } else { v };
                    format!("{:>3}", (v.trunc() as i64).clamp(0, 999))
                }
            };
            put(&(digits + unit), &mut mask);
            mask[IND_DEGREE] = true;
        }
        "speed" => {
            let text = match values.get("mem_speed") {
                Some(&v) if v != 0.0 => (v.round() as i64).clamp(0, 9999).to_string(),
                _ => "--".into(),
            };
            put(&text, &mut mask);
            mask[IND_MT] = true;
        }
        _ => {
            let text = match values.get("mem_used_gb") {
                None => "--".into(),
                Some(&v) => (v.trunc() as i64).clamp(0, 9999).to_string(),
            };
            put(&text, &mut mask);
            mask[IND_G] = true;
        }
    }
    mask
}

pub fn parse_hex(text: &str) -> Rgb {
    let t = text.trim().trim_start_matches('#');
    let t: String = if t.len() == 3 { t.chars().flat_map(|c| [c, c]).collect() } else { t.to_string() };
    let p = |i: usize| t.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
    match (p(0), p(2), p(4)) {
        (Some(r), Some(g), Some(b)) => (r, g, b),
        _ => (255, 255, 255),
    }
}

/// TRCC's colour wheel: red, yellow, green, cyan, blue, magenta.
fn wheel(pos: f64) -> Rgb {
    let p = pos.rem_euclid(1.0) * 6.0;
    let i = p as usize;
    let f = p - i as f64;
    let up = (255.0 * f) as u8;
    let down = (255.0 * (1.0 - f)) as u8;
    [(255, up, 0), (down, 255, 0), (0, 255, up), (0, down, 255), (up, 0, 255), (255, 0, down)][i % 6]
}

pub fn linked_color(value: Option<f64>) -> Option<Rgb> {
    let v = value?;
    for (limit, c) in LINKED_SCALE {
        if v < limit {
            return Some(c);
        }
    }
    Some(LINKED_SCALE[4].1)
}

fn scale(c: Rgb, f: f64) -> Rgb {
    ((c.0 as f64 * f) as u8, (c.1 as f64 * f) as u8, (c.2 as f64 * f) as u8)
}

/// Per-group colours for one tick.
pub struct ColorRenderer {
    pub last_linked: Rgb,
}

impl Default for ColorRenderer {
    fn default() -> Self {
        ColorRenderer { last_linked: LINKED_SCALE[0].1 }
    }
}

const TICK_S: f64 = 0.030;

impl ColorRenderer {
    pub fn group_colors(&mut self, spec: &Value, t: f64, values: &Readings, groups: usize, sync_frame: Option<&[Rgb]>) -> Vec<Rgb> {
        let mode = spec.s("mode").unwrap_or("sync");
        let tick = (t / TICK_S) as i64;
        let base = parse_hex(spec.s("color").unwrap_or("#ffffff"));
        let mut out: Vec<Rgb> = match mode {
            "off" => return vec![(0, 0, 0); groups],
            "static" => vec![base; groups],
            "breathing" => {
                let k = tick.rem_euclid(66);
                let level = if k < 33 { k as f64 / 33.0 } else { (66 - k) as f64 / 33.0 };
                vec![scale(base, 0.2 + 0.8 * level); groups]
            }
            "color_cycle" => vec![wheel(tick as f64 / 168.0); groups],
            "rainbow" => (0..groups).map(|g| wheel((tick as f64 * 4.0 + g as f64 * 768.0 / (groups as f64 * 6.0)) / 768.0)).collect(),
            "temperature" | "load" => {
                let key = if mode == "temperature" { "mem_temp" } else { "ram_used" };
                if let Some(c) = linked_color(values.get(key).copied()) {
                    self.last_linked = c;
                }
                vec![self.last_linked; groups]
            }
            "sync" if sync_frame.is_some() => {
                let f = sync_frame.unwrap();
                let mut out: Vec<Rgb> = f.iter().take(groups).copied().collect();
                if out.is_empty() {
                    out.push(base);
                }
                let last = *out.last().unwrap();
                out.resize(groups, last);
                return out;
            }
            _ => vec![base; groups],
        };
        let bright = spec.f("brightness").unwrap_or(100.0).trunc().clamp(0.0, 100.0) / 100.0;
        if bright < 1.0 {
            for c in out.iter_mut() {
                *c = scale(*c, bright);
            }
        }
        out
    }
}

/// Logical-order LED colours: each lit LED takes its group's colour.
pub fn compose(mask: &[bool], group_colors: &[Rgb]) -> Vec<Rgb> {
    let mut out = vec![(0, 0, 0); mask.len()];
    for (color, leds) in group_colors.iter().zip(mc3_groups()) {
        for i in leds {
            if mask[i] {
                out[i] = *color;
            }
        }
    }
    out
}

pub fn state_dir() -> PathBuf {
    if let Ok(p) = std::env::var("LCONNECT_STATE_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let base = std::env::var("XDG_STATE_HOME").ok().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| expand_user("~/.local/state"));
    base.join("lconnect")
}

fn cache_path() -> PathBuf {
    state_dir().join("thermalright.json")
}

pub fn load_cached(key: &str) -> Option<(u8, u8)> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let e = v.get(key)?;
    Some((e.f("pm")? as u8, e.f("sub").unwrap_or(0.0) as u8))
}

pub fn save_cached(key: &str, pm: u8, sub: u8) {
    let path = cache_path();
    let mut data: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).filter(|v: &Value| v.is_object()).unwrap_or_else(|| json!({}));
    data[key] = json!({"pm": pm, "sub": sub});
    let res = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&data).unwrap() + "\n")?;
        std::fs::rename(&tmp, &path)
    })();
    if let Err(e) = res {
        log::debug!("cannot cache Thermalright handshake: {e}");
    }
}

struct SendState {
    last_frame_at: Option<Instant>,
    last_sent: Option<Vec<u8>>,
    last_sent_at: Option<Instant>,
}

pub struct ThermalrightLed {
    pub usb: UsbBulk,
    pub pm: Option<u8>,
    pub sub: Option<u8>,
    /// live | cached | assumed | config
    pub source: &'static str,
    pub model: Option<Model>,
    send: Mutex<SendState>,
}

impl ThermalrightLed {
    pub fn open(dev: &Device<GlobalContext>) -> UsbResult<Self> {
        Ok(ThermalrightLed {
            usb: UsbBulk::with_endpoints(dev, "Thermalright LED", 0, EP_OUT, EP_IN)?,
            pm: None,
            sub: None,
            source: "none",
            model: None,
            send: Mutex::new(SendState { last_frame_at: None, last_sent: None, last_sent_at: None }),
        })
    }

    pub fn id(&self) -> String {
        self.usb.location.key()
    }

    pub fn name(&self) -> String {
        match (self.model, self.pm) {
            (Some(m), _) => format!("Thermalright {}", m.name),
            (None, Some(pm)) => format!("Thermalright LED (PM {pm})"),
            _ => "Thermalright LED".into(),
        }
    }

    pub fn close(&self) {
        self.usb.close();
    }

    pub fn handshake(&self, attempts: usize) -> UsbResult<Option<(u8, u8)>> {
        for _ in 0..attempts {
            let got = {
                let _g = self.usb.lock();
                self.usb.flush();
                std::thread::sleep(Duration::from_millis(50));
                self.usb.write(&init_packet(), 1000)?;
                std::thread::sleep(Duration::from_millis(200));
                parse_handshake(self.usb.read(REPORT_SIZE, 500)?.as_deref())
            };
            if got.is_some() {
                return Ok(got);
            }
        }
        Ok(None)
    }

    /// Work out the model: live handshake, else the cached one, else assume an MC-3.
    pub fn identify(&mut self, forced_model: &str) -> Option<Model> {
        let got = match self.handshake(2) {
            Ok(g) => g,
            Err(e) => {
                log::debug!("{}: handshake failed: {e}", self.id());
                None
            }
        };
        if let Some((pm, sub)) = got {
            self.pm = Some(pm);
            self.sub = Some(sub);
            self.source = "live";
            save_cached(&self.id(), pm, sub);
        } else if let Some((pm, sub)) = load_cached(&self.id()) {
            self.pm = Some(pm);
            self.sub = Some(sub);
            self.source = "cached";
        }
        if let Some(m) = model_by_key(forced_model) {
            self.model = Some(m);
            if self.pm.is_none() {
                self.source = "config";
            }
        } else if let Some(pm) = self.pm {
            self.model = model_by_pm(pm);
        } else {
            self.model = Some(MC3);
            self.source = "assumed";
        }
        log::info!("{}: {} (pm={:?} sub={:?}, {})", self.id(), self.name(), self.pm, self.sub, self.source);
        self.model
    }

    /// Send one frame (logical LED order). Unchanged frames are only resent every `keepalive`.
    pub fn show(&self, logical: &[Rgb], keepalive: Duration) -> UsbResult<bool> {
        let packet = frame_packet(&to_wire_order(logical));
        let mut st = self.send.lock();
        let now = Instant::now();
        if st.last_sent.as_deref() == Some(&packet[..]) && st.last_sent_at.map(|a| now.duration_since(a) < keepalive).unwrap_or(false) {
            return Ok(false);
        }
        if let Some(at) = st.last_frame_at {
            let since = now.duration_since(at);
            if since < FRAME_GAP {
                std::thread::sleep(FRAME_GAP - since);
            }
        }
        if self.write(&packet).is_err() {
            self.usb.reopen()?;
            self.write(&packet)?;
        }
        let at = Instant::now();
        st.last_frame_at = Some(at);
        st.last_sent = Some(packet);
        st.last_sent_at = Some(at);
        Ok(true)
    }

    fn write(&self, packet: &[u8]) -> UsbResult<()> {
        let _g = self.usb.lock();
        for rep in reports(packet) {
            self.usb.write(&rep, 200)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_digits(mask: &[bool]) -> String {
        let all = "0123456789CF- ";
        (0..4)
            .map(|d| {
                let leds = mc3_digit(d);
                let segs: String = SEGMENT_ORDER.chars().zip(leds).filter(|(_, l)| mask[*l]).map(|(s, _)| s).collect();
                all.chars().find(|c| glyph(*c) == segs).unwrap_or('?')
            })
            .collect()
    }
    fn vals(pairs: &[(&str, f64)]) -> Readings {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn packets() {
        let p = init_packet();
        assert_eq!(&p[..4], &MAGIC);
        assert_eq!(p[12], 1);
        let mut reply = [0u8; 64];
        reply[..4].copy_from_slice(&MAGIC);
        reply[4] = 1;
        reply[5] = 128;
        reply[12] = 1;
        assert_eq!(parse_handshake(Some(&reply)), Some((128, 1)));
        reply[12] = 2;
        assert_eq!(parse_handshake(Some(&reply)), None);
        let pkt = frame_packet(&vec![(255, 128, 0); 31]);
        assert_eq!(pkt.len(), 20 + 93);
        assert_eq!(u16::from_le_bytes([pkt[16], pkt[17]]), 93);
        assert_eq!(&pkt[20..23], &[102, 51, 0]);
        assert_eq!(reports(&pkt).len(), 2);
        let mut sorted = MC3_WIRE_ORDER.to_vec();
        sorted.sort();
        assert_eq!(sorted, (0..31).collect::<Vec<_>>());
    }

    #[test]
    fn digits() {
        let m = display_mask("temp", &vals(&[("mem_temp", 42.7)]), "C");
        assert_eq!(lit_digits(&m), " 42C");
        assert!(m[IND_DEGREE] && !m[IND_MT]);
        assert_eq!(lit_digits(&display_mask("temp", &vals(&[("mem_temp", 40.0)]), "F")), "104F");
        assert_eq!(lit_digits(&display_mask("temp", &vals(&[]), "C")), " --C");
        assert_eq!(lit_digits(&display_mask("speed", &vals(&[("mem_speed", 6000.0)]), "C")), "6000");
        assert_eq!(lit_digits(&display_mask("speed", &vals(&[]), "C")), "  --");
        assert_eq!(lit_digits(&display_mask("used", &vals(&[("mem_used_gb", 17.9)]), "C")), "  17");
        let spec = json!({"circulate": true, "interval": 3});
        let got: Vec<_> = [0.0, 3.1, 6.1, 9.1].iter().map(|t| display_source(&spec, *t)).collect();
        assert_eq!(got, vec!["temp", "speed", "used", "temp"]);
        assert_eq!(display_source(&json!({"display": "bogus"}), 0.0), "temp");
    }

    #[test]
    fn colours() {
        let mut r = ColorRenderer::default();
        let e = vals(&[]);
        assert_eq!(r.group_colors(&json!({"mode": "static", "color": "#ff0000", "brightness": 50}), 0.0, &e, 5, None), vec![(127, 0, 0); 5]);
        assert_eq!(r.group_colors(&json!({"mode": "off"}), 0.0, &e, 5, None), vec![(0, 0, 0); 5]);
        let levels: Vec<u8> = (0..66).map(|i| r.group_colors(&json!({"mode": "breathing", "color": "#ffffff"}), i as f64 * 0.03, &e, 1, None)[0].0).collect();
        assert!(*levels.iter().min().unwrap() >= 50 && *levels.iter().max().unwrap() == 255);
        assert_eq!(r.group_colors(&json!({"mode": "temperature"}), 0.0, &vals(&[("mem_temp", 45.0)]), 1, None), vec![(0, 255, 0)]);
        assert_eq!(r.group_colors(&json!({"mode": "temperature"}), 0.0, &vals(&[("mem_temp", 95.0)]), 1, None), vec![(255, 0, 0)]);
        assert_eq!(r.group_colors(&json!({"mode": "temperature"}), 0.0, &e, 1, None), vec![(255, 0, 0)]);
        let out = r.group_colors(&json!({"mode": "sync", "brightness": 10}), 0.0, &e, 5, Some(&[(1, 2, 3), (4, 5, 6)]));
        assert_eq!(out, vec![(1, 2, 3), (4, 5, 6), (4, 5, 6), (4, 5, 6), (4, 5, 6)]);
        let spec = spec_for(&json!({"thermalright": {"*": {"mode": "rainbow", "unit": "F"}, "dev1": {"mode": "static"}}}), "dev1");
        assert_eq!(spec["mode"], "static");
        assert_eq!(spec["unit"], "F");
        assert_eq!(spec["display"], "temp");
    }
}
