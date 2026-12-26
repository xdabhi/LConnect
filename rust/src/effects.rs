//! RGB effects rendered on the host.
//!
//! An effect spec is a JSON object:
//! `{"effect": "rainbow_wave", "colors": ["#ff0000"], "speed": 50, "brightness": 80, "direction": "cw"}`.
//! `frame(spec, t, zones)` returns one frame for a device whose LEDs are split into
//! zones. Wireless fans get a whole looping animation uploaded once (`loop_frames`);
//! everything else is streamed by calling `frame` repeatedly.

use crate::config::Get;
use crate::devices::wireless::Rgb;
use serde_json::Value;
use std::f64::consts::PI;

pub const EFFECTS: &[(&str, &str)] = &[
    ("off", "Off"),
    ("static", "Static"),
    ("breathing", "Breathing"),
    ("color_cycle", "Color cycle"),
    ("rainbow", "Rainbow"),
    ("rainbow_wave", "Rainbow wave"),
    ("spin", "Spin"),
    ("meteor", "Meteor"),
    ("wave", "Color wave"),
    ("twinkle", "Twinkle"),
    ("gradient", "Gradient"),
    ("strobe", "Strobe"),
    ("heartbeat", "Heartbeat"),
    ("marquee", "Marquee"),
    ("alternating", "Alternating"),
    ("scanner", "Scanner"),
    ("candle", "Candle"),
    ("starry_night", "Starry night"),
    ("rainbow_breathing", "Rainbow breathing"),
    ("aurora", "Aurora"),
];

pub fn is_animated(effect: &str) -> bool {
    if crate::lcfx::is_lc(effect) {
        return effect != "lc_static";
    }
    EFFECTS.iter().any(|e| e.0 == effect) && !matches!(effect, "off" | "static" | "gradient")
}

pub fn parse_color(v: &Value) -> Option<Rgb> {
    match v {
        Value::Array(a) if a.len() >= 3 => Some((crate::config::num(&a[0])? as u8, crate::config::num(&a[1])? as u8, crate::config::num(&a[2])? as u8)),
        Value::String(s) => parse_hex(s),
        _ => None,
    }
}

pub fn parse_hex(text: &str) -> Option<Rgb> {
    let t = text.trim().trim_start_matches('#');
    let t: String = if t.len() == 3 { t.chars().flat_map(|c| [c, c]).collect() } else { t.to_string() };
    let p = |i: usize| t.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
    Some((p(0)?, p(2)?, p(4)?))
}

pub fn to_hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

/// speed 1..100 -> period 10 s .. 0.75 s (log scale).
pub fn period_seconds(speed: f64) -> f64 {
    let s = speed.trunc().clamp(1.0, 100.0) / 100.0;
    10.0 * 0.075f64.powf(s)
}

/// colorsys.hsv_to_rgb
pub fn hsv(h: f64, s: f64, v: f64) -> Rgb {
    let h = h.rem_euclid(1.0);
    let (r, g, b) = if s == 0.0 {
        (v, v, v)
    } else {
        let i = (h * 6.0).floor();
        let f = h * 6.0 - i;
        let p = v * (1.0 - s);
        let q = v * (1.0 - s * f);
        let t = v * (1.0 - s * (1.0 - f));
        match (i as i64).rem_euclid(6) {
            0 => (v, t, p),
            1 => (q, v, p),
            2 => (p, v, t),
            3 => (p, q, v),
            4 => (t, p, v),
            _ => (v, p, q),
        }
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

fn mix(a: Rgb, b: Rgb, f: f64) -> Rgb {
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

pub fn scale(c: Rgb, f: f64) -> Rgb {
    let f = f.clamp(0.0, 1.0);
    ((c.0 as f64 * f) as u8, (c.1 as f64 * f) as u8, (c.2 as f64 * f) as u8)
}

pub fn palette(spec: &Value) -> Vec<Rgb> {
    let cols: Vec<Rgb> = spec.get("colors").and_then(|c| c.as_array()).map(|a| a.iter().filter_map(parse_color).collect()).unwrap_or_default();
    if cols.is_empty() {
        vec![(255, 0, 0)]
    } else {
        cols
    }
}

/// Walk through a palette like L-Connect does: each colour stays solid for most
/// of its stretch and blends into the next only near the edge, x in [0,1).
fn pick_sharp(cols: &[Rgb], x: f64) -> Rgb {
    let n = cols.len();
    if n == 1 {
        return cols[0];
    }
    const HOLD: f64 = 0.6;
    let pos = x.rem_euclid(1.0) * n as f64;
    let i = pos as usize;
    let f = ((pos - i as f64 - HOLD) / (1.0 - HOLD)).clamp(0.0, 1.0);
    mix(cols[i % n], cols[(i + 1) % n], f * f * (3.0 - 2.0 * f))
}

/// Smoothly walk through a palette, x in [0,1).
fn pick(cols: &[Rgb], x: f64) -> Rgb {
    let n = cols.len();
    if n == 1 {
        return cols[0];
    }
    let pos = x.rem_euclid(1.0) * n as f64;
    let i = pos as usize;
    mix(cols[i % n], cols[(i + 1) % n], pos - i as f64)
}

// --- Python's random.Random, so twinkle looks the same as in the Python version ----
struct Mt {
    mt: [u32; 624],
    idx: usize,
}

impl Mt {
    fn init_genrand(s: u32) -> Self {
        let mut mt = [0u32; 624];
        mt[0] = s;
        for i in 1..624 {
            mt[i] = 1812433253u32.wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
        Mt { mt, idx: 624 }
    }

    /// random.Random(seed) for a non-negative integer seed below 2^32.
    fn python_seed(seed: u32) -> Self {
        let key = [seed];
        let mut m = Self::init_genrand(19650218);
        let (mut i, mut j) = (1usize, 0usize);
        let n = 624;
        for _ in 0..n.max(key.len()) {
            m.mt[i] = (m.mt[i] ^ (m.mt[i - 1] ^ (m.mt[i - 1] >> 30)).wrapping_mul(1664525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= n {
                m.mt[0] = m.mt[n - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..n - 1 {
            m.mt[i] = (m.mt[i] ^ (m.mt[i - 1] ^ (m.mt[i - 1] >> 30)).wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i >= n {
                m.mt[0] = m.mt[n - 1];
                i = 1;
            }
        }
        m.mt[0] = 0x8000_0000;
        m
    }

    fn next_u32(&mut self) -> u32 {
        if self.idx >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_b0df;
                }
                self.mt[k] = v;
            }
            self.idx = 0;
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    fn random(&mut self) -> f64 {
        let a = (self.next_u32() >> 5) as f64;
        let b = (self.next_u32() >> 6) as f64;
        (a * 67108864.0 + b) / 9007199254740992.0
    }

    fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let k = usize::BITS - n.leading_zeros();
        loop {
            let r = (self.next_u32() >> (32 - k)) as usize;
            if r < n {
                return r;
            }
        }
    }
}

pub fn frame(spec: &Value, t: f64, zones: &[usize]) -> Vec<Rgb> {
    // an L-Connect effect on RAM, a header or a sleeve: as it runs round the fans
    if let Some(out) = crate::lcfx::strip_frame(spec, t, zones) {
        return out;
    }
    // one the fans' engine refused: its closest own effect
    let effect = match spec.s("effect") {
        Some(e) if crate::lcfx::is_lc(e) => crate::lcfx::fallback(e),
        e => e.unwrap_or("static"),
    };
    let cols = palette(spec);
    let bright = spec.f("brightness").unwrap_or(100.0).trunc().clamp(0.0, 100.0) / 100.0;
    let period = period_seconds(spec.f("speed").unwrap_or(50.0));
    let mut phase = (t / period).rem_euclid(1.0);
    if spec.s("direction").unwrap_or("cw") == "ccw" {
        phase = -phase;
    }
    let total: usize = zones.iter().sum();
    if effect == "off" || total == 0 {
        return vec![(0, 0, 0); total];
    }
    let totf = total.max(1) as f64;
    let mut out: Vec<Rgb> = match effect {
        "static" => vec![cols[0]; total],
        "gradient" => {
            let mut c = cols.clone();
            if c.len() > 1 {
                c.push(cols[0]);
            }
            (0..total).map(|i| pick(&c, i as f64 / totf)).collect()
        }
        "breathing" => {
            let level = 0.5 - 0.5 * (2.0 * PI * phase).cos();
            let color = if cols.len() > 1 { pick(&cols, (t / period).floor() / cols.len() as f64) } else { cols[0] };
            vec![scale(color, 0.03 + 0.97 * level); total]
        }
        "color_cycle" => {
            let c = if cols.len() > 1 { cols.clone() } else { vec![cols[0], (0, 0, 0)] };
            vec![pick(&c, phase); total]
        }
        "rainbow" => vec![hsv(phase, 1.0, 1.0); total],
        "rainbow_wave" => (0..total).map(|i| hsv(phase + i as f64 / totf, 1.0, 1.0)).collect(),
        "wave" => {
            let mut c = cols.clone();
            if c.len() == 1 {
                c.push((0, 0, 0));
            }
            (0..total).map(|i| pick_sharp(&c, phase + i as f64 / totf)).collect()
        }
        "spin" | "meteor" => {
            // short tails, as in L-Connect, so the ring isn't a dim smear
            let tail = if effect == "spin" { 0.2 } else { 0.3 };
            let mut out = Vec::with_capacity(total);
            for (zi, &n) in zones.iter().enumerate() {
                let color = cols[zi % cols.len()];
                let nf = n as f64;
                for i in 0..n {
                    // how far (in LEDs) this LED is behind the head
                    let back = (phase * nf - i as f64).rem_euclid(nf);
                    let mut f = (1.0 - back / (tail * nf)).max(0.0);
                    if effect == "meteor" {
                        f *= f;
                    }
                    // the LED the head is moving onto fades in, so the head glides
                    // instead of jumping from LED to LED
                    if back > nf - 1.0 {
                        f = f.max(back - (nf - 1.0));
                    }
                    out.push(scale(color, f));
                }
            }
            out
        }
        "twinkle" => (0..total)
            .map(|i| {
                let mut rnd = Mt::python_seed((i * 7919) as u32);
                let offset = rnd.random();
                let color = cols[rnd.randbelow(cols.len())];
                let x = (phase * 2.0 + offset).rem_euclid(1.0);
                let f = if x < 1.0 / 3.0 { (PI * x * 3.0).sin().max(0.0) } else { 0.0 };
                scale(color, f)
            })
            .collect(),
        // One flash per colour each period.
        "strobe" => {
            let n = cols.len() as f64;
            let x = phase.rem_euclid(1.0) * n;
            let on = x.fract() < 0.25;
            let color = cols[(x as usize).min(cols.len() - 1)];
            vec![if on { color } else { (0, 0, 0) }; total]
        }
        // Two quick beats, then rest.
        "heartbeat" => {
            let x = phase.rem_euclid(1.0);
            let beat = |c: f64, w: f64| (-((x - c) / w).powi(2)).exp();
            let f = beat(0.1, 0.04).max(0.7 * beat(0.28, 0.05));
            vec![scale(cols[0], 0.04 + 0.96 * f); total]
        }
        // Every third LED lit, stepping along; with two colours or more the gaps take the second.
        "marquee" => {
            let step = (phase.rem_euclid(1.0) * 6.0).floor() as usize;
            let gap = if cols.len() > 1 { cols[1] } else { (0, 0, 0) };
            per_zone(zones, |_, i, _| if (i + step) % 3 == 0 { cols[0] } else { gap })
        }
        // Neighbouring LEDs take alternate colours, swapping smoothly twice a period.
        "alternating" => {
            let a = cols[0];
            let b = if cols.len() > 1 { cols[1] } else { (0, 0, 0) };
            let f = 0.5 - 0.5 * (2.0 * PI * phase).cos();
            per_zone(zones, |_, i, _| if i % 2 == 0 { mix(a, b, f) } else { mix(b, a, f) })
        }
        // A bright eye with a short tail sweeping back and forth (Larson scanner).
        "scanner" => {
            let x = phase.rem_euclid(1.0);
            let pos = if x < 0.5 { x * 2.0 } else { 2.0 - x * 2.0 };
            per_zone(zones, |zi, i, n| {
                let p = if n > 1 { i as f64 / (n - 1) as f64 } else { 0.0 };
                let d = (p - pos).abs() * n as f64;
                scale(cols[zi % cols.len()], (1.0 - d / 2.5).max(0.0))
            })
        }
        // Flicker in the first colour: each LED wavers on its own (a sum of sines, so it loops).
        "candle" => (0..total)
            .map(|i| {
                let mut rnd = Mt::python_seed((i * 104_729 + 17) as u32);
                let (a, b, c) = (rnd.random(), rnd.random(), rnd.random());
                let w = 2.0 * PI * phase;
                let f = 0.72 + 0.12 * (3.0 * w + 6.28 * a).sin() + 0.09 * (7.0 * w + 6.28 * b).sin() + 0.07 * (13.0 * w + 6.28 * c).sin();
                scale(cols[0], f)
            })
            .collect(),
        // The first colour dimmed, with stars of the other colours (white if none) fading in and out.
        "starry_night" => {
            let base = scale(cols[0], 0.25);
            let stars: Vec<Rgb> = if cols.len() > 1 { cols[1..].to_vec() } else { vec![(255, 255, 255)] };
            (0..total)
                .map(|i| {
                    let mut rnd = Mt::python_seed((i * 6007 + 3) as u32);
                    let offset = rnd.random();
                    let star = stars[rnd.randbelow(stars.len())];
                    let x = (phase + offset).rem_euclid(1.0);
                    let f = if x < 0.3 { (PI * x / 0.3).sin() } else { 0.0 };
                    mix(base, star, f)
                })
                .collect()
        }
        // Breathing three times a period while the hue goes round once.
        "rainbow_breathing" => {
            let level = 0.5 - 0.5 * (2.0 * PI * phase * 3.0).cos();
            vec![scale(hsv(phase, 1.0, 1.0), 0.03 + 0.97 * level); total]
        }
        // Slow drifting bands blending the colours (two sines, so it loops).
        "aurora" => {
            let c = if cols.len() > 1 { cols.clone() } else { vec![cols[0], scale(cols[0], 0.15)] };
            (0..total)
                .map(|i| {
                    let p = i as f64 / totf;
                    let w = 2.0 * PI * phase;
                    let x = 0.5 + 0.3 * (2.0 * PI * p + w).sin() + 0.2 * (2.0 * PI * 2.0 * p - 2.0 * w).sin();
                    let mut c2 = c.clone();
                    c2.push(c[0]);
                    pick(&c2, x.clamp(0.0, 0.999) * (c.len() as f64) / (c2.len() as f64))
                })
                .collect()
        }
        _ => vec![cols[0]; total],
    };
    if bright < 1.0 {
        for c in out.iter_mut() {
            *c = scale(*c, bright);
        }
    }
    out
}

/// One colour per LED, laid out zone by zone: `f(zone, index in zone, zone size)`.
fn per_zone(zones: &[usize], f: impl Fn(usize, usize, usize) -> Rgb) -> Vec<Rgb> {
    let mut out = Vec::with_capacity(zones.iter().sum());
    for (zi, &n) in zones.iter().enumerate() {
        for i in 0..n {
            out.push(f(zi, i, n));
        }
    }
    out
}

/// One seamless period as (frames, interval_ms) for hardware playback.
pub fn loop_frames(spec: &Value, zones: &[usize], max_frames: usize) -> (Vec<Vec<Rgb>>, i64) {
    let effect = spec.s("effect").unwrap_or("static");
    if !is_animated(effect) {
        return (vec![frame(spec, 0.0, zones)], 1000);
    }
    let mut period = period_seconds(spec.f("speed").unwrap_or(50.0));
    let pal = palette(spec);
    if effect == "breathing" && pal.len() > 1 {
        period *= pal.len() as f64;
    }
    let n = ((period / 0.04) as usize).clamp(8, max_frames.max(8));
    let interval = ((period * 1000.0 / n as f64) as i64).max(10);
    let frames = (0..n).map(|k| frame(spec, k as f64 * period / n as f64, zones)).collect();
    (frames, interval)
}

// ---------------------------------------------------------------------------
// CL fans: hub and outer ring
//
// A UNI FAN CL (and each radiator fan of a HydroShift II) has 24 LEDs:
// [0, 8) the hub, [8, 16) and [16, 24) the two rows of the outer ring.
// The hub LEDs are wired out of ring order. Layout from sgtaziz/lian-li-linux
// (MIT), crates/lianli-media/src/rgb/cl/engine.rs.

/// The parts of a CL-style device that can take their own effect, in config order.
pub const PARTS: &[(&str, &str)] = &[("pump", "Pump ring"), ("hub", "Hub"), ("ring", "Outer ring")];

// The hub's 8 LEDs sit in a circle like the ring's, but numbered the other way round
// (sgtaziz/lian-li-linux places one track as hub LED k and ring LED 7 - k). So hub
// step i uses LED 7 - i: each hub LED then shows the colour of the ring beside it,
// and a wave turns with the outer ring and flows on to the next fan with it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClLayout {
    /// A 24-LED pump ring comes first (HydroShift II).
    pub pump: bool,
    pub fans: usize,
}

impl ClLayout {
    pub fn led_count(&self) -> usize {
        self.base() + 24 * self.fans
    }

    fn base(&self) -> usize {
        if self.pump {
            24
        } else {
            0
        }
    }

    pub fn parts(&self) -> Vec<&'static str> {
        PARTS.iter().map(|p| p.0).filter(|p| *p != "pump" || self.pump).collect()
    }

    /// LED index of step `i` (0..8) of `part` on fan `fan`; the ring has two rows.
    pub fn leds(&self, part: &str, fan: usize, i: usize) -> [usize; 2] {
        let base = self.base() + fan * 24;
        match part {
            "hub" => {
                let l = base + 7 - i;
                [l, l]
            }
            _ => [base + 8 + i, base + 16 + i],
        }
    }
}

/// The effect a part runs: its own entry under "regions", else the whole spec.
pub fn part_spec(spec: &Value, part: &str) -> Value {
    if let Some(p) = spec.get("regions").and_then(|r| r.get(part)).filter(|v| v.as_object().map(|o| !o.is_empty()).unwrap_or(false)) {
        return p.clone();
    }
    let mut s = spec.clone();
    if let Some(o) = s.as_object_mut() {
        o.remove("regions");
    }
    s
}

/// True if the effect, or any part's own effect, moves.
pub fn spec_animated(spec: &Value) -> bool {
    is_animated(spec.s("effect").unwrap_or(""))
        || spec.get("regions").and_then(|r| r.as_object()).map(|o| o.values().any(|p| is_animated(p.s("effect").unwrap_or("")))).unwrap_or(false)
}

/// A frame for a device made of zones (an OpenRGB motherboard's headers): the
/// whole-device effect, with each zone that has its own entry under "regions"
/// ("zone:0", "zone:1"...) drawn with that instead.
pub fn zoned_frame(spec: &Value, t: f64, zones: &[usize]) -> Vec<Rgb> {
    let whole = part_spec(spec, "");
    let mut out = frame(&whole, t, zones);
    let Some(regions) = spec.get("regions").and_then(|r| r.as_object()) else { return out };
    let mut start = 0;
    for (i, &n) in zones.iter().enumerate() {
        if let Some(own) = regions.get(&format!("zone:{i}")).filter(|v| v.as_object().map(|o| !o.is_empty()).unwrap_or(false)) {
            let colors = if own.s("effect") == Some("none") { vec![(0, 0, 0); n] } else { frame(own, t, &[n]) };
            out[start..start + n].copy_from_slice(&colors);
        }
        start += n;
    }
    out
}

/// Like `zoned_frame`, but a zone with `rows[i]` strips (an ARGB cable sleeve) is drawn as
/// that many lights, each copied over its strip's LEDs, so effects move strip by strip
/// along the cable instead of LED by LED through the wiring.
pub fn zoned_frame_rows(spec: &Value, t: f64, zones: &[usize], rows: &[usize]) -> Vec<Rgb> {
    let rows_of = |i: usize, n: usize| rows.get(i).copied().filter(|&r| r > 0 && r < n);
    if !zones.iter().enumerate().any(|(i, &n)| rows_of(i, n).is_some()) {
        return zoned_frame(spec, t, zones);
    }
    let small: Vec<usize> = zones.iter().enumerate().map(|(i, &n)| rows_of(i, n).unwrap_or(n)).collect();
    let colors = zoned_frame(spec, t, &small);
    let mut out = Vec::with_capacity(zones.iter().sum());
    let mut start = 0;
    for (i, &n) in zones.iter().enumerate() {
        let m = small[i];
        for j in 0..n {
            out.push(colors.get(start + j * m / n).copied().unwrap_or((0, 0, 0)));
        }
        start += m;
    }
    out
}

/// Length of one seamless loop of `spec`, or None when it doesn't move.
pub fn loop_period(spec: &Value) -> Option<f64> {
    let effect = spec.s("effect").unwrap_or("static");
    if !is_animated(effect) {
        return None;
    }
    let mut period = period_seconds(spec.f("speed").unwrap_or(50.0));
    let pal = palette(spec);
    if effect == "breathing" && pal.len() > 1 {
        period *= pal.len() as f64;
    }
    Some(period)
}

/// One frame for a CL-style device. `time(part)` gives the time to render that part at.
pub fn cl_frame_at(spec: &Value, layout: ClLayout, time: impl Fn(&str, &Value) -> f64) -> Vec<Rgb> {
    let mut out = vec![(0, 0, 0); layout.led_count()];
    for part in layout.parts() {
        let ps = part_spec(spec, part);
        if ps.s("effect") == Some("none") {
            continue;
        }
        let t = time(part, &ps);
        if part == "pump" {
            let ring = frame(&ps, t, &[24]);
            out[..24].copy_from_slice(&ring);
            continue;
        }
        let zones = vec![8; layout.fans];
        let colors = frame(&ps, t, &zones);
        for fan in 0..layout.fans {
            for i in 0..8 {
                for l in layout.leds(part, fan, i) {
                    out[l] = colors[fan * 8 + i];
                }
            }
        }
    }
    out
}

/// One frame at time `t` (for previews and streaming).
pub fn cl_frame(spec: &Value, t: f64, layout: ClLayout) -> Vec<Rgb> {
    cl_frame_at(spec, layout, |_, _| t)
}

/// A seamless loop for a CL-style device. Each part's loop is stretched a little so
/// that a whole number of its loops fits the longest one.
pub fn cl_loop_frames(spec: &Value, layout: ClLayout, max_frames: usize) -> (Vec<Vec<Rgb>>, i64) {
    let periods: Vec<f64> = layout.parts().iter().filter_map(|p| loop_period(&part_spec(spec, p))).collect();
    let Some(total) = periods.iter().copied().reduce(f64::max) else {
        return (vec![cl_frame(spec, 0.0, layout)], 1000);
    };
    let n = ((total / 0.04) as usize).clamp(8, max_frames.max(8));
    let interval = ((total * 1000.0 / n as f64) as i64).max(10);
    let frames = (0..n)
        .map(|k| {
            let t = k as f64 * total / n as f64;
            cl_frame_at(spec, layout, |_, ps| match loop_period(ps) {
                Some(p) => {
                    let loops = (total / p).round().max(1.0);
                    t * p * loops / total
                }
                None => 0.0,
            })
        })
        .collect();
    (frames, interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_random_matches() {
        let mut r = Mt::python_seed(7919);
        assert_eq!(r.random(), 0.6392620987771694);
        assert_eq!(r.randbelow(3), 0);
        let mut r = Mt::python_seed(0);
        assert_eq!(r.random(), 0.8444218515250481);
        let mut r = Mt::python_seed(7919 * 300);
        assert_eq!(r.random(), 0.4008561431484188);
        assert_eq!(r.randbelow(5), 3);
    }

    #[test]
    fn shapes() {
        for (name, _) in EFFECTS {
            let spec = json!({"effect": name, "colors": ["#ff0000", "#00ff00"], "speed": 50, "brightness": 50});
            assert_eq!(frame(&spec, 1.23, &[24, 24]).len(), 48);
            let (frames, interval) = loop_frames(&spec, &[24, 24], 90);
            assert!(!frames.is_empty() && interval >= 10);
        }
        assert_eq!(hsv(0.0, 1.0, 1.0), (255, 0, 0));
        // every effect loops: one period later it looks the same (uploaded loops depend on it)
        for (name, _) in EFFECTS {
            for cols in [json!(["#ff0000"]), json!(["#ff0000", "#00ff00", "#0000ff"])] {
                let spec = json!({"effect": name, "colors": cols, "speed": 50});
                let p = loop_period(&spec).unwrap_or(1.0);
                for t in [0.013, 0.37, 1.9] {
                    let a = frame(&spec, t, &[8, 16]);
                    let b = frame(&spec, t + p, &[8, 16]);
                    let close = a.iter().zip(&b).all(|(x, y)| (x.0 as i32 - y.0 as i32).abs() <= 2 && (x.1 as i32 - y.1 as i32).abs() <= 2 && (x.2 as i32 - y.2 as i32).abs() <= 2);
                    assert!(close, "{name} doesn't loop");
                }
            }
        }
        // strobe: one flash per colour, dark in between
        let s3 = json!({"effect": "strobe", "colors": ["#ff0000", "#00ff00"], "speed": 50});
        let p = period_seconds(50.0);
        assert_eq!(frame(&s3, 0.01 * p, &[1])[0], (255, 0, 0));
        assert_eq!(frame(&s3, 0.3 * p, &[1])[0], (0, 0, 0));
        assert_eq!(frame(&s3, 0.51 * p, &[1])[0], (0, 255, 0));
        // marquee: every third LED
        let m = frame(&json!({"effect": "marquee", "colors": ["#ffffff"]}), 0.0, &[6]);
        assert_eq!(m.iter().filter(|c| **c == (255, 255, 255)).count(), 2);
        // a zone with its own effect and brightness, the rest on the whole-device one
        let spec = json!({"effect": "static", "colors": ["#ffffff"], "brightness": 100,
            "regions": {"zone:1": {"effect": "static", "colors": ["#ffffff"], "brightness": 20}}});
        let out = zoned_frame(&spec, 0.0, &[2, 3, 1]);
        assert_eq!(out.len(), 6);
        assert_eq!(out[0], (255, 255, 255));
        assert_eq!(out[2], (51, 51, 51));
        assert_eq!(out[4], (51, 51, 51));
        assert_eq!(out[5], (255, 255, 255));
        assert!(!spec_animated(&spec));
        assert!(spec_animated(&json!({"effect": "static", "regions": {"zone:0": {"effect": "rainbow"}}})));
        assert_eq!(period_seconds(100.0), 0.75);
    }
}

#[cfg(test)]
mod golden {
    use super::*;
    use serde_json::json;

    /// Frames generated by the Python effects module (tests/data/effects.json).
    #[test]
    fn matches_python() {
        let data: Value = serde_json::from_str(include_str!("../tests/data/effects.json")).unwrap();
        let rgb = |v: &Value| -> Vec<Rgb> { v.as_array().unwrap().iter().map(|p| (p[0].as_u64().unwrap() as u8, p[1].as_u64().unwrap() as u8, p[2].as_u64().unwrap() as u8)).collect() };
        for case in data.as_array().unwrap() {
            // Spin and meteor glide between LEDs now; the Python ones jump.  The
            // tails and the wave are sharper too, to look like L-Connect's.
            let spec = case.get("loop").unwrap_or(&case["spec"]);
            if matches!(spec.s("effect"), Some("spin" | "meteor" | "wave")) {
                continue;
            }
            if let Some(spec) = case.get("loop") {
                let (frames, interval) = loop_frames(spec, &[24, 24], 90);
                assert_eq!(frames.len() as u64, case["n"].as_u64().unwrap(), "{spec}");
                assert_eq!(interval, case["interval"].as_i64().unwrap(), "{spec}");
                assert_eq!(frames[0], rgb(&case["first"]), "{spec}");
                assert_eq!(*frames.last().unwrap(), rgb(&case["last"]), "{spec}");
                continue;
            }
            let zones: Vec<usize> = case["zones"].as_array().unwrap().iter().map(|z| z.as_u64().unwrap() as usize).collect();
            let got = frame(&case["spec"], case["t"].as_f64().unwrap(), &zones);
            assert_eq!(got, rgb(&case["frame"]), "{} t={}", case["spec"], case["t"]);
        }
    }

    #[test]
    fn strips_move_together() {
        let spec = json!({"effect": "meteor", "colors": ["#ff0000"], "speed": 40});
        let out = zoned_frame_rows(&spec, 0.7, &[0, 96, 0], &[0, 12, 0]);
        assert_eq!(out.len(), 96);
        for strip in 0..12 {
            assert!(out[strip * 8..strip * 8 + 8].iter().all(|&c| c == out[strip * 8]));
        }
        assert_eq!(zoned_frame_rows(&spec, 0.7, &[96], &[0]), zoned_frame(&spec, 0.7, &[96]));
    }

    #[test]
    fn wave_keeps_the_picked_colours() {
        // most LEDs show one of the two colours, not a mix of them
        let spec = json!({"effect": "wave", "colors": ["#8a5cff", "#ff2030"], "speed": 50, "brightness": 100});
        let out = frame(&spec, 0.3, &[48]);
        let pure = out.iter().filter(|&&c| c == (0x8a, 0x5c, 0xff) || c == (0xff, 0x20, 0x30)).count();
        assert!(pure * 2 > out.len(), "{pure} of {}", out.len());
    }

    #[test]
    fn meteor_head_glides() {
        // No LED may jump from dark to bright between two frames of a slow meteor.
        let spec = json!({"effect": "meteor", "colors": ["#ff0000"], "speed": 40});
        let (frames, _) = loop_frames(&spec, &[8], 90);
        for k in 0..frames.len() {
            let (a, b) = (&frames[k], &frames[(k + 1) % frames.len()]);
            for i in 0..8 {
                assert!((b[i].0 as i32 - a[i].0 as i32).abs() < 80, "frame {k} led {i}: {} -> {}", a[i].0, b[i].0);
            }
        }
    }

    #[test]
    fn cl_layout_covers_every_led_once_per_row() {
        let l = ClLayout { pump: true, fans: 3 };
        let mut hit = vec![0; l.led_count()];
        for part in ["hub", "ring"] {
            for fan in 0..3 {
                for i in 0..8 {
                    let [a, b] = l.leds(part, fan, i);
                    hit[a] += 1;
                    if b != a {
                        hit[b] += 1;
                    }
                }
            }
        }
        assert!(hit[..24].iter().all(|&h| h == 0));
        assert!(hit[24..].iter().all(|&h| h == 1));
    }

    #[test]
    fn cl_parts_take_their_own_effect() {
        let spec = json!({"effect": "static", "colors": ["#ffffff"],
            "regions": {"hub": {"effect": "static", "colors": ["#ff0000"]}, "ring": {"effect": "static", "colors": ["#0000ff"]}}});
        let l = ClLayout { pump: true, fans: 2 };
        let f = cl_frame(&spec, 0.0, l);
        assert!(f[..24].iter().all(|&c| c == (255, 255, 255)));
        for fan in 0..2 {
            let b = 24 + fan * 24;
            assert!(f[b..b + 8].iter().all(|&c| c == (255, 0, 0)));
            assert!(f[b + 8..b + 24].iter().all(|&c| c == (0, 0, 255)));
        }
        let (frames, _) = cl_loop_frames(&spec, l, 90);
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn cl_static_hub_with_moving_ring() {
        let spec = json!({"effect": "static", "colors": ["#ffffff"],
            "regions": {"hub": {"effect": "static", "colors": ["#ff0000"]}, "ring": {"effect": "meteor", "colors": ["#0000ff"], "speed": 50}}});
        let l = ClLayout { pump: false, fans: 3 };
        let (frames, _) = cl_loop_frames(&spec, l, 90);
        assert!(frames.len() > 1);
        for f in &frames {
            for fan in 0..3 {
                assert!(f[fan * 24..fan * 24 + 8].iter().all(|&c| c == (255, 0, 0)));
            }
        }
        assert_ne!(frames[0][8..24], frames[frames.len() / 2][8..24]);
    }

    #[test]
    fn cl_hub_and_ring_move_in_step() {
        let spec = json!({"effect": "static",
            "regions": {"hub": {"effect": "meteor", "colors": ["#ff0000"], "speed": 50}, "ring": {"effect": "meteor", "colors": ["#00ff00"], "speed": 50}}});
        let l = ClLayout { pump: false, fans: 2 };
        let (frames, _) = cl_loop_frames(&spec, l, 90);
        for f in &frames {
            for fan in 0..2 {
                for i in 0..8 {
                    let hub = f[l.leds("hub", fan, i)[0]];
                    let ring = f[l.leds("ring", fan, i)[0]];
                    assert_eq!(hub.0, ring.1, "frame step {i}");
                }
            }
        }
    }

    #[test]
    fn cl_loop_mixes_periods() {
        let spec = json!({"effect": "spin", "colors": ["#ffffff"], "speed": 10,
            "regions": {"hub": {"effect": "rainbow", "speed": 80}}});
        let (frames, interval) = cl_loop_frames(&spec, ClLayout { pump: false, fans: 3 }, 90);
        assert!(frames.len() >= 8 && frames.len() <= 90);
        assert!(interval >= 10);
        assert!(frames.iter().all(|f| f.len() == 72));
    }
}
