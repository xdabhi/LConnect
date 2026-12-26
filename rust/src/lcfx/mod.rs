//! L-Connect 3's own hub and outer-ring effects for UNI FAN CL fans and the
//! HydroShift II's radiator fans.
//!
//! The effect generators under `cl/` (and `chase.rs`) are copied from
//! sgtaziz/lian-li-linux, crates/lianli-media/src/rgb/cl (MIT licence, see
//! LICENSE-lian-li-linux.txt), which rebuilt them from L-Connect's behaviour.
//! Only their `use` paths were changed; `shared.rs` stands in for the types they
//! took from the rest of that project. This file maps LConnect's lighting specs
//! onto them.

#[allow(dead_code)]
pub(crate) mod chase;
#[allow(dead_code, clippy::all)]
pub(crate) mod cl;
#[allow(dead_code, clippy::all)]
pub(crate) mod h2;
#[allow(dead_code, clippy::all)]
pub(crate) mod sync;
pub mod shared;

use crate::config::Get;
use crate::devices::wireless::Rgb;
use crate::effects::{self, ClLayout};
use serde_json::Value;
use shared::{RgbDirection, RgbEffect, RgbMode, RgbRegionConfig, RgbScope};

/// L-Connect effects: (config key, label, engine mode). Keys start with "lc_".
pub const MODES: &[(&str, &str, RgbMode)] = &[
    ("lc_static", "Static", RgbMode::Static),
    ("lc_rainbow", "Rainbow", RgbMode::Rainbow),
    ("lc_rainbow_morph", "Rainbow Morph", RgbMode::RainbowMorph),
    ("lc_breathing", "Breathing", RgbMode::Breathing),
    ("lc_runway", "Runway", RgbMode::Runway),
    ("lc_meteor", "Meteor", RgbMode::Meteor),
    ("lc_twinkle", "Twinkle", RgbMode::Twinkle),
    ("lc_tai_chi", "Tai Chi", RgbMode::TaiChi),
    ("lc_color_cycle", "Color Cycle", RgbMode::ColorCycle),
    ("lc_mop_up", "Mop Up", RgbMode::MopUp),
    ("lc_meteor_rainbow", "Meteor Rainbow", RgbMode::MeteorRainbow),
    ("lc_colorful_meteor", "Colorful Meteor", RgbMode::ColorfulMeteor),
    ("lc_lottery", "Lottery", RgbMode::Lottery),
    ("lc_warning", "Warning", RgbMode::Warning),
    ("lc_voice", "Voice", RgbMode::Voice),
    ("lc_mixing", "Mixing", RgbMode::Mixing),
    ("lc_tide", "Tide", RgbMode::Tide),
    ("lc_scan", "Scan", RgbMode::Scan),
    ("lc_double_meteor", "Double Meteor", RgbMode::DoubleMeteor),
    ("lc_meteor_contest", "Meteor Contest", RgbMode::MeteorContest),
    ("lc_meteor_mix", "Meteor Mix", RgbMode::MeteorMix),
    ("lc_return_arc", "Return Arc", RgbMode::ReturnArc),
    ("lc_double_arc", "Double Arc", RgbMode::DoubleArc),
    ("lc_door", "Door", RgbMode::Door),
    ("lc_heart_beat", "Heart Beat", RgbMode::HeartBeat),
    ("lc_heart_beat_runway", "Heart Beat Runway", RgbMode::HeartBeatRunway),
    ("lc_disco", "Disco", RgbMode::Disco),
    ("lc_electric_current", "Electric Current", RgbMode::ElectricCurrent),
    ("lc_reflect", "Reflect", RgbMode::Reflect),
    ("lc_gradient_ribbon", "Gradient Ribbon", RgbMode::GradientRibbon),
    ("lc_wing", "Wing", RgbMode::Wing),
    ("lc_drumming", "Drumming", RgbMode::Drumming),
    ("lc_boomerang", "Boomerang", RgbMode::Boomerang),
    ("lc_candy_box", "Candy Box", RgbMode::CandyBox),
];

/// Effects only the HydroShift II pump ring has.
pub const PUMP_ONLY: &[(&str, &str, RgbMode)] = &[("lc_pump", "Pump", RgbMode::Pump), ("lc_bounce", "Bounce", RgbMode::Bounce)];

pub fn is_lc(effect: &str) -> bool {
    effect.starts_with("lc_")
}

/// The closest of LConnect's own effects, for devices that can't run an L-Connect
/// effect (motherboard headers, RAM, the pump ring) when it is set globally.
pub fn fallback(effect: &str) -> &'static str {
    match effect {
        "lc_static" => "static",
        "lc_rainbow" | "lc_rainbow_morph" | "lc_candy_box" | "lc_disco" => "rainbow",
        "lc_breathing" | "lc_heart_beat" | "lc_warning" | "lc_voice" | "lc_drumming" => "breathing",
        "lc_twinkle" | "lc_lottery" => "twinkle",
        "lc_color_cycle" | "lc_tide" | "lc_mixing" | "lc_door" => "color_cycle",
        "lc_gradient_ribbon" | "lc_meteor_rainbow" | "lc_colorful_meteor" => "rainbow_wave",
        _ => "meteor",
    }
}

/// The L-Connect effect that LConnect's own effect becomes on CL fans, which
/// always run L-Connect's engine, so they look and apply as in L-Connect 3.
pub fn equivalent(effect: &str) -> &'static str {
    if let Some(m) = MODES.iter().chain(PUMP_ONLY).find(|m| m.0 == effect) {
        return m.0;
    }
    match effect {
        "off" => "off",
        "none" => "none",
        "breathing" => "lc_breathing",
        "heartbeat" => "lc_heart_beat",
        "rainbow" | "rainbow_breathing" => "lc_rainbow_morph",
        "rainbow_wave" => "lc_rainbow",
        "aurora" => "lc_gradient_ribbon",
        "color_cycle" | "wave" => "lc_color_cycle",
        "meteor" => "lc_meteor",
        "spin" | "marquee" | "alternating" => "lc_runway",
        "scanner" => "lc_scan",
        "twinkle" | "starry_night" | "candle" => "lc_twinkle",
        "strobe" => "lc_warning",
        _ => "lc_static",
    }
}

fn mode_of(effect: &str) -> Option<RgbMode> {
    let key = equivalent(effect);
    if key == "off" {
        return Some(RgbMode::Off);
    }
    MODES.iter().chain(PUMP_ONLY).find(|m| m.0 == key).map(|m| m.2)
}

/// One part's spec as the engine's effect.
fn to_effect(spec: &Value, scope: RgbScope) -> RgbEffect {
    let name = spec.s("effect").unwrap_or("static");
    let disabled = name == "none";
    let colors: Vec<[u8; 3]> = effects::palette(spec).into_iter().take(4).map(|(r, g, b)| [r, g, b]).collect();
    let speed = ((spec.f("speed").unwrap_or(50.0).clamp(1.0, 100.0) - 1.0) / 99.0 * 4.0).round() as u8;
    let brightness = (spec.f("brightness").unwrap_or(100.0).clamp(0.0, 100.0) / 25.0).round() as u8;
    let direction = if spec.s("direction") == Some("ccw") { RgbDirection::CounterClockwise } else { RgbDirection::Clockwise };
    let mode = mode_of(name).unwrap_or(RgbMode::Static);
    let mut colors = colors;
    // L-Connect's effects take four colours (Static and Breathing one per fan): repeat
    // the ones picked, so no colour shows that wasn't chosen
    let picked = colors.len().max(1);
    while colors.len() < 4 {
        colors.push(colors.get(colors.len() % picked).copied().unwrap_or([255, 255, 255]));
    }
    RgbEffect { mode, colors, speed, brightness, direction, scope, disabled }
}

/// True if the device spec, or one of its CL parts, uses an L-Connect effect.
pub fn uses_lc(spec: &Value) -> bool {
    ["", "hub", "ring"].iter().any(|p| is_lc(effects::part_spec(spec, p).s("effect").unwrap_or("")))
}

/// A whole looping animation for a CL-style device from L-Connect's effects, with
/// its frame interval in hundredths of an RF tick. LConnect's own effects are drawn
/// as their L-Connect `equivalent`. None when the engine refuses it.
pub fn render(spec: &Value, layout: ClLayout) -> Option<(Vec<Vec<Rgb>>, u32)> {
    if !(1..=4).contains(&layout.fans) {
        return None;
    }
    let regions = vec![
        RgbRegionConfig { effect: to_effect(&effects::part_spec(spec, "hub"), RgbScope::Center), flip: false },
        RgbRegionConfig { effect: to_effect(&effects::part_spec(spec, "ring"), RgbScope::Outer), flip: false },
    ];
    let anim = match cl::render(&regions, layout.fans) {
        Ok(a) => a,
        Err(e) => {
            log::warn!("L-Connect effect not drawn: {e}");
            return None;
        }
    };
    let hundredths = anim.interval_hundredths.max(100);
    if !layout.pump {
        let frames = anim.frames.iter().map(|f| f.iter().map(|c| (c[0], c[1], c[2])).collect()).collect();
        return Some((frames, hundredths));
    }
    // The pump ring runs its own L-Connect animation; play both on one clock.
    let pspec = effects::part_spec(spec, "pump");
    let (pframes, ph) = pump_animation(&pspec).unwrap_or_else(|| (vec![vec![(0, 0, 0); 24]], hundredths));
    let (n, p) = (anim.frames.len().max(1), pframes.len().max(1));
    let fan_loop = n as u64 * hundredths as u64;
    let pump_loop = p as u64 * ph as u64;
    // the longer loop sets the frame count and interval
    let (count, step) = if pump_loop > fan_loop && p > 1 { (p, ph) } else { (n, hundredths) };
    let frames = (0..count)
        .map(|k| {
            let t = k as u64 * step as u64;
            let mut out: Vec<Rgb> = Vec::with_capacity(layout.led_count());
            out.extend_from_slice(&pframes[((t / ph.max(1) as u64) as usize) % p]);
            out.extend(anim.frames[((t / hundredths as u64) as usize) % n].iter().map(|c| (c[0], c[1], c[2])));
            out
        })
        .collect();
    Some((frames, step))
}

/// The 24-LED pump ring as an L-Connect animation: its own pump effect where L-Connect
/// has one, otherwise the fans' version of the effect laid around the ring, so the
/// ring can run the same effect as the fans. None when the ring isn't controlled.
pub fn pump_animation(spec: &Value) -> Option<(Vec<Vec<Rgb>>, u32)> {
    if spec.s("effect") == Some("none") {
        return None;
    }
    let effect = to_effect(spec, RgbScope::All);
    let to_rgb = |f: &Vec<[u8; 3]>| f.iter().map(|c| (c[0], c[1], c[2])).collect::<Vec<Rgb>>();
    if let Some((frames, h)) = h2::render(&effect) {
        return Some((frames.iter().map(to_rgb).collect(), h.max(100)));
    }
    // three fans' outer rings are a 24-LED loop, the size of the pump ring
    let outer = RgbEffect { scope: RgbScope::Outer, ..effect };
    let anim = cl::render(&[RgbRegionConfig { effect: outer, flip: false }], 3).ok()?;
    let frames = anim
        .frames
        .iter()
        .map(|f| {
            // fan k's ring LED 8 + (7 - i) is step i of the loop; the pump ring runs
            // the other way round (LED 23 is step 0), as L-Connect's own pump effects do
            let mut ring = vec![(0, 0, 0); 24];
            for (fan, chunk) in f.chunks(24).enumerate().take(3) {
                for i in 0..8 {
                    let c = chunk[15 - i];
                    ring[23 - (fan * 8 + i)] = (c[0], c[1], c[2]);
                }
            }
            ring
        })
        .collect();
    Some((frames, anim.interval_hundredths.max(100)))
}

/// One loop of an L-Connect effect laid along a line of `steps` lights (8 to 32): the
/// fans' outer-ring version over steps / 8 fans, read as one track, and its interval.
/// Cached, as LConnect draws these 25 times a second.
fn track_animation(spec: &Value, steps: usize) -> Option<std::sync::Arc<(Vec<Vec<Rgb>>, u32)>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    type Cache = Mutex<HashMap<(String, usize), Option<Arc<(Vec<Vec<Rgb>>, u32)>>>>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let fans = steps.div_ceil(8).clamp(1, 4);
    let key = (spec.to_string(), fans);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let effect = RgbEffect { scope: RgbScope::Outer, ..to_effect(spec, RgbScope::Outer) };
    let made = cl::render(&[RgbRegionConfig { effect, flip: false }], fans).ok().map(|anim| {
        let tracks: Vec<Vec<Rgb>> = anim
            .frames
            .iter()
            .map(|f| {
                // fan k's ring LED 8 + (7 - i) is step i of the loop
                let mut track = Vec::with_capacity(fans * 8);
                for chunk in f.chunks(24).take(fans) {
                    for i in 0..8 {
                        let c = chunk[15 - i];
                        track.push((c[0], c[1], c[2]));
                    }
                }
                track
            })
            .collect();
        Arc::new((tracks, anim.interval_hundredths.max(100)))
    });
    let mut c = cache.lock().unwrap();
    if c.len() > 64 {
        c.clear();
    }
    c.insert(key, made.clone());
    made
}

/// An L-Connect effect on a device that LConnect streams itself (RAM, an ARGB header,
/// a sleeve): each zone shows the effect as it runs round the fans' outer rings,
/// stretched over the zone's LEDs. None when `spec` isn't an L-Connect effect.
pub fn strip_frame(spec: &Value, t: f64, zones: &[usize]) -> Option<Vec<Rgb>> {
    let key = spec.s("effect")?;
    if !MODES.iter().any(|m| m.0 == key) {
        return None;
    }
    // Streamed devices take any brightness, not only L-Connect's five steps: draw at
    // full brightness and scale it down here.
    let bright = spec.f("brightness").unwrap_or(100.0).clamp(0.0, 100.0) / 100.0;
    let mut full = spec.clone();
    full["brightness"] = Value::from(100);
    let spec = &full;
    let mut out = Vec::with_capacity(zones.iter().sum());
    for &n in zones {
        if n == 0 {
            continue;
        }
        let anim = track_animation(spec, n)?;
        let (tracks, h) = (&anim.0, anim.1);
        let k = ((t.max(0.0) * 160_000.0 / h as f64) as usize) % tracks.len().max(1);
        let track = &tracks[k];
        let m = track.len().max(1);
        out.extend((0..n).map(|j| effects::scale(track[(j * m / n).min(m - 1)], bright)));
    }
    Some(out)
}

/// L-Connect 3's Sync lighting effects (key, label, engine mode), in L-Connect's order.
pub const SYNC_MODES: &[(&str, &str, RgbMode)] = &[
    ("lc_rainbow", "Rainbow", RgbMode::Rainbow),
    ("lc_rainbow_morph", "Rainbow Morph", RgbMode::RainbowMorph),
    ("lc_static", "Static", RgbMode::Static),
    ("lc_breathing", "Breathing", RgbMode::Breathing),
    ("lc_runway", "Runway", RgbMode::Runway),
    ("lc_meteor", "Meteor", RgbMode::Meteor),
    ("lc_stack", "Stack", RgbMode::Stack),
    ("lc_twinkle", "Twinkle", RgbMode::Twinkle),
    ("lc_color_cycle", "Color Cycle", RgbMode::ColorCycle),
    ("lc_cover_cycle", "Cover Cycle", RgbMode::CoverCycle),
    ("lc_wave", "Wave", RgbMode::Wave),
    ("lc_meteor_shower", "Meteor Shower", RgbMode::MeteorShower),
    ("lc_disco", "Disco", RgbMode::Disco),
    ("lc_blow_up", "Blow Up", RgbMode::BlowUp),
    ("lc_heart_beat", "Heart Beat", RgbMode::HeartBeat),
    ("lc_warning", "Warning", RgbMode::Warning),
    ("lc_sea_flow", "Sea Flow", RgbMode::SeaFlow),
    ("lc_ripple", "Ripple", RgbMode::Ripple),
    ("lc_echo", "Echo", RgbMode::Echo),
];

/// Each physical LED's place on the sync line: the pump ring's 24 first (in its own
/// order), then each fan as 8 steps, its hub and both ring rows lit together (hub LED k
/// and ring LED 8 + (7 - k) share step k), as in sgtaziz/lian-li-linux's sync layout.
pub fn sync_map(layout: ClLayout) -> Vec<usize> {
    let mut map = Vec::with_capacity(layout.led_count());
    let base = if layout.pump {
        map.extend(0..24);
        24
    } else {
        0
    };
    for fan in 0..layout.fans {
        let b = base + fan * 8;
        map.extend((0..8).map(|k| b + k));
        map.extend((0..8).rev().map(|k| b + k));
        map.extend((0..8).rev().map(|k| b + k));
    }
    map
}

/// A device on the sync line.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncDev {
    /// Lian Li wireless fans or AIO: frames are uploaded and played by the device.
    Cl(ClLayout),
    /// Something LConnect streams itself (RAM, an ARGB header, a sleeve): each zone's
    /// LEDs and, if set, the strips they sit in (0 = LED by LED).
    Strip(Vec<(usize, usize)>),
    /// The pump ring of the AIO with this id, placed on the line by itself. Without
    /// one, the pump ring comes just before that AIO's fans.
    PumpOf(String),
}

impl SyncDev {
    fn steps(&self) -> usize {
        match self {
            SyncDev::Cl(l) => (if l.pump { 24 } else { 0 }) + l.fans * 8,
            SyncDev::Strip(z) => z.iter().map(|&(n, r)| if r > 0 && r < n { r } else { n }).sum(),
            SyncDev::PumpOf(_) => 24,
        }
    }

    /// Each physical LED's step on the device's stretch of the line.
    fn map(&self) -> Vec<usize> {
        match self {
            SyncDev::Cl(l) => sync_map(*l),
            SyncDev::PumpOf(_) => (0..24).collect(),
            SyncDev::Strip(z) => {
                let mut out = Vec::new();
                let mut start = 0;
                for &(n, r) in z {
                    let m = if r > 0 && r < n { r } else { n };
                    out.extend((0..n).map(|j| start + j * m / n.max(1)));
                    start += m;
                }
                out
            }
        }
    }

    fn led_count(&self) -> usize {
        match self {
            SyncDev::Cl(l) => l.led_count(),
            SyncDev::Strip(z) => z.iter().map(|z| z.0).sum(),
            SyncDev::PumpOf(_) => 24,
        }
    }
}

/// Device sequencing (L-Connect 3's Sync lighting): one effect along a line through
/// `devices` in order. "continuous" draws one effect over the whole line, so it flows
/// from device to device; "matched" has every device run the same effect at once.
/// `sync` holds effect, colors, speed, brightness, direction, kind and reverse (ids
/// laid the other way round). Returns each device's frames and interval. On the
/// continuous line all share one frame count and interval, so frame k of every device
/// belongs to the same moment: the wireless devices play their frames from the dongle's
/// clock, and LConnect shows the streamed ones from the same clock (`sync_index`).
pub fn sync_plan(sync: &Value, devices: &[(String, SyncDev)]) -> Vec<(String, Vec<Vec<Rgb>>, u32)> {
    let devices: Vec<&(String, SyncDev)> = devices
        .iter()
        .filter(|d| match &d.1 {
            SyncDev::Cl(l) => (1..=4).contains(&l.fans) || l.pump,
            SyncDev::Strip(_) => d.1.led_count() > 0,
            SyncDev::PumpOf(aio) => devices.iter().any(|o| &o.0 == aio && matches!(o.1, SyncDev::Cl(l) if l.pump)),
        })
        .collect();
    if devices.is_empty() {
        return Vec::new();
    }
    let key = sync.s("effect").unwrap_or("lc_rainbow");
    let mode = SYNC_MODES.iter().find(|m| m.0 == key).map(|m| m.2).unwrap_or(RgbMode::Rainbow);
    let native = sync.s("kind") == Some("matched") || matches!(mode, RgbMode::RainbowMorph | RgbMode::Twinkle);
    let reversed = |id: &str| sync.get("reverse").and_then(|r| r.as_array()).is_some_and(|a| a.iter().any(|v| v.as_str() == Some(id)));
    let mut out: Vec<(String, Vec<Vec<Rgb>>, u32)> = Vec::new();
    if native && MODES.iter().any(|m| m.0 == key) {
        // every device draws the effect itself; L-Connect's per-device version
        let mut spec = sync.clone();
        if let Some(o) = spec.as_object_mut() {
            o.remove("regions");
        }
        for (id, dev) in &devices {
            let anim = match dev {
                SyncDev::PumpOf(_) => continue,
                SyncDev::Cl(l) if l.fans == 0 => pump_animation(&spec),
                SyncDev::Cl(l) => render(&spec, *l),
                SyncDev::Strip(_) => {
                    // the same L-Connect effect, as it runs round the fans, along the
                    // device's lights (strip by strip where strips are set)
                    let steps = dev.steps();
                    track_animation(&spec, steps).map(|anim| {
                        let m = anim.0.first().map(|t| t.len()).unwrap_or(1).max(1);
                        let map = dev.map();
                        let frames = anim.0.iter().map(|track| map.iter().map(|&i| track[(i * m / steps.max(1)).min(m - 1)]).collect()).collect();
                        (frames, anim.1)
                    })
                }
            };
            if let Some((frames, h)) = anim {
                out.push((id.clone(), frames, h));
            }
        }
    } else {
        let mut effect = to_effect(sync, RgbScope::All);
        effect.mode = if native { RgbMode::Rainbow } else { mode };
        // the Sync list takes up to six colours, unused ones black
        effect.colors = effects::palette(sync).into_iter().take(6).map(|(r, g, b)| [r, g, b]).collect();
        // An AIO whose pump ring has its own place on the line: its fans' stretch
        // leaves the pump out, and the ring's LEDs come from the ring's own place.
        let has_own_pump = |id: &str| devices.iter().any(|d| d.1 == SyncDev::PumpOf(id.to_string()));
        let steps_of = |id: &str, dev: &SyncDev| match dev {
            SyncDev::Cl(l) if l.pump && has_own_pump(id) => l.fans * 8,
            d => d.steps(),
        };
        let total: usize = devices.iter().map(|d| steps_of(&d.0, &d.1)).sum();
        let Some(anim) = sync::render(&effect, total.clamp(24, 720)) else { return Vec::new() };
        let h = anim.interval_hundredths.max(100);
        // each entry's first step on the line
        let mut starts: Vec<usize> = Vec::with_capacity(devices.len());
        let mut offset = 0;
        for (id, dev) in &devices {
            starts.push(offset);
            offset += steps_of(id, dev);
        }
        let place = |entry: usize, l: usize| -> usize {
            let (id, dev) = devices[entry];
            let steps = steps_of(id, dev);
            starts[entry] + if reversed(id) { steps - 1 - l.min(steps - 1) } else { l }
        };
        for (e, (id, dev)) in devices.iter().enumerate() {
            // each physical LED's place on the whole line
            let line: Vec<usize> = match dev {
                SyncDev::PumpOf(_) => continue,
                SyncDev::Cl(l) if l.pump && has_own_pump(id) => {
                    let pe = devices.iter().position(|d| d.1 == SyncDev::PumpOf(id.to_string())).unwrap();
                    let fans = sync_map(ClLayout { pump: false, fans: l.fans });
                    (0..24).map(|i| place(pe, i)).chain(fans.into_iter().map(|s| place(e, s))).collect()
                }
                d => d.map().into_iter().map(|s| place(e, s)).collect(),
            };
            let frames = anim
                .frames
                .iter()
                .map(|f| {
                    line.iter()
                        .map(|&at| {
                            let c = f.get(at).copied().unwrap_or([0; 3]);
                            (c[0], c[1], c[2])
                        })
                        .collect()
                })
                .collect();
            out.push((id.clone(), frames, h));
        }
    }
    // Each device's own brightness ("dim": {id: percent}), on top of the effect's. An
    // AIO's pump ring placed by itself has its own ("<id>#pump").
    let dim = |id: &str| sync.get("dim").and_then(|d| d.get(id)).and_then(|v| v.as_f64()).map(|p| (p / 100.0).clamp(0.0, 1.0));
    for (id, frames, _) in out.iter_mut() {
        let own = dim(id);
        let pump = if devices.iter().any(|d| d.1 == SyncDev::PumpOf(id.clone())) { dim(&format!("{id}#pump")) } else { own };
        let is_aio = devices.iter().any(|d| &d.0 == id && matches!(d.1, SyncDev::Cl(l) if l.pump));
        if own.is_none() && pump.is_none() {
            continue;
        }
        for f in frames.iter_mut() {
            for (i, c) in f.iter_mut().enumerate() {
                let k = if is_aio && i < 24 { pump } else { own };
                if let Some(k) = k {
                    *c = effects::scale(*c, k);
                }
            }
        }
    }
    // Every wireless device must fit one upload. Halving the frames of one alone would
    // put it out of step, so halve them all together.
    let is_cl = |id: &str| devices.iter().any(|d| d.0 == id && matches!(d.1, SyncDev::Cl(_)));
    for _ in 0..6 {
        let too_big = out.iter().any(|(id, f, h)| is_cl(id) && crate::devices::wireless::rgb_upload_packets(&[0; 6], &[0; 6], f, *h as i64).is_err());
        if !too_big {
            break;
        }
        for (_, f, h) in out.iter_mut() {
            *f = f.iter().step_by(2).cloned().collect();
            *h *= 2;
        }
    }
    out
}

/// Which frame a looping animation shows at `ticks` of the dongle's RGB clock (one
/// tick is 0.625 ms), as the wireless devices pick it.
pub fn sync_index(ticks: u64, hundredths: u32, frames: usize) -> usize {
    ((ticks * 100 / hundredths.max(1) as u64) % frames.max(1) as u64) as usize
}

/// The frame the device shows at time `t` (seconds), for the app's preview.
pub fn frame_at(spec: &Value, layout: ClLayout, t: f64) -> Option<Vec<Rgb>> {
    let (frames, hundredths) = render(spec, layout)?;
    let ms = hundredths as f64 / 160.0;
    let k = ((t * 1000.0 / ms) as usize) % frames.len().max(1);
    frames.into_iter().nth(k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pump_ring_runs_the_fans_effect_in_step() {
        // Color Cycle has no pump version: the ring runs the fans' wipe, frame for frame
        let spec = json!({"effect": "lc_color_cycle", "colors": ["#8a5cff", "#ff2030"], "speed": 50, "brightness": 100});
        let (frames, _) = render(&spec, ClLayout { pump: true, fans: 3 }).unwrap();
        let fan_only = render(&spec, ClLayout { pump: false, fans: 3 }).unwrap().0;
        assert_eq!(frames.len(), fan_only.len());
        for (f, g) in frames.iter().zip(&fan_only) {
            assert_eq!(&f[24..], &g[..]);
            // ring LED 23 - i matches the first fan's ring step i
            for i in 0..8 {
                assert_eq!(f[23 - i], g[15 - i]);
            }
        }
        // every effect gives the pump ring something
        for (key, _, _) in MODES.iter().chain(PUMP_ONLY) {
            let (f, _) = pump_animation(&json!({"effect": key, "colors": ["#ff0000"], "speed": 50, "brightness": 100})).unwrap_or_else(|| panic!("{key}"));
            assert!(!f.is_empty() && f.iter().all(|x| x.len() == 24), "{key}");
        }
    }

    #[test]
    fn sync_flows_from_device_to_device() {
        let devs = vec![
            ("aio".to_string(), SyncDev::Cl(ClLayout { pump: true, fans: 3 })),
            ("top".to_string(), SyncDev::Cl(ClLayout { pump: false, fans: 3 })),
            ("bottom".to_string(), SyncDev::Cl(ClLayout { pump: false, fans: 3 })),
            ("ram".to_string(), SyncDev::Strip(vec![(10, 0), (10, 0)])),
            ("sleeve".to_string(), SyncDev::Strip(vec![(0, 0), (96, 12)])),
        ];
        for (key, _, _) in SYNC_MODES {
            for kind in ["continuous", "matched"] {
                let sync = json!({"effect": key, "kind": kind, "colors": ["#ff0000", "#00ff00", "#0000ff"], "speed": 50, "brightness": 100});
                let plan = sync_plan(&sync, &devs);
                assert_eq!(plan.len(), 5, "{key} {kind}");
                let (n, h) = (plan[0].1.len(), plan[0].2);
                assert!(n > 0 && h >= 100);
                for (id, f, hh) in &plan {
                    let dev = &devs.iter().find(|d| &d.0 == id).unwrap().1;
                    assert!(f.iter().all(|x| x.len() == dev.led_count()), "{key} {id}");
                    // continuous: one clock for all
                    if kind == "continuous" && !matches!(*key, "lc_rainbow_morph" | "lc_twinkle") {
                        assert_eq!((f.len(), *hh), (n, h), "{key}");
                    }
                    if matches!(dev, SyncDev::Cl(_)) {
                        assert!(crate::devices::wireless::rgb_upload_packets(&[0; 6], &[0; 6], f, *hh as i64).is_ok(), "{key} {kind} {id}");
                    }
                }
            }
        }
        // a meteor's head reaches the second device after it leaves the first
        let plan = sync_plan(&json!({"effect": "lc_meteor", "colors": ["#ff0000"], "speed": 50, "brightness": 100}), &devs[1..3]);
        let lit = |f: &Vec<Rgb>| f.iter().any(|c| c.0 > 200);
        let first = (0..plan[0].1.len()).find(|&k| lit(&plan[0].1[k])).unwrap();
        let second = (0..plan[1].1.len()).find(|&k| lit(&plan[1].1[k])).unwrap();
        assert!(second > first, "{first} {second}");
        // the sleeve's 12 strips are 12 steps: the 8 LEDs of a strip always match
        let plan = sync_plan(&json!({"effect": "lc_meteor", "colors": ["#ff0000"], "speed": 50, "brightness": 100}), &devs[4..]);
        for f in &plan[0].1 {
            for strip in 0..12 {
                assert!(f[strip * 8..strip * 8 + 8].iter().all(|&c| c == f[strip * 8]));
            }
        }
        // a pump ring placed after the AIO's fans lights after them
        let devs2 = vec![
            ("aio".to_string(), SyncDev::Cl(ClLayout { pump: true, fans: 3 })),
            ("aio#pump".to_string(), SyncDev::PumpOf("aio".to_string())),
        ];
        let plan = sync_plan(&json!({"effect": "lc_meteor", "colors": ["#ff0000"], "speed": 50, "brightness": 100}), &devs2);
        assert_eq!(plan.len(), 1);
        let f = &plan[0].1;
        let fan_first = (0..f.len()).find(|&k| f[k][24..].iter().any(|c| c.0 > 200)).unwrap();
        let pump_first = (0..f.len()).find(|&k| f[k][..24].iter().any(|c| c.0 > 200)).unwrap();
        assert!(pump_first > fan_first, "{fan_first} {pump_first}");
        // a device's own brightness dims only that device
        let full = sync_plan(&json!({"effect": "lc_static", "colors": ["#ff0000"], "brightness": 100}), &devs[3..5]);
        let half = sync_plan(&json!({"effect": "lc_static", "colors": ["#ff0000"], "brightness": 100, "dim": {"sleeve": 50}}), &devs[3..5]);
        assert_eq!(full[0].1[0], half[0].1[0]);
        assert!(half[1].1[0][0].0 < full[1].1[0][0].0 && half[1].1[0][0].0 > 0);
        assert_eq!(sync_index(0, 6000, 10), 0);
        assert_eq!(sync_index(60, 6000, 10), 1);
        assert_eq!(sync_index(600, 6000, 10), 0);
    }

    #[test]
    fn strips_run_the_fans_effects() {
        // a 12-LED RAM stick and a 12-strip sleeve take L-Connect's Color Cycle in the
        // picked colours only, and it moves
        for key in ["lc_color_cycle", "lc_mixing", "lc_meteor", "lc_static", "lc_rainbow"] {
            let spec = json!({"effect": key, "colors": ["#8a5cff", "#ff2030"], "speed": 50, "brightness": 100});
            let a = strip_frame(&spec, 0.0, &[12]).unwrap();
            assert_eq!(a.len(), 12, "{key}");
            assert_eq!(strip_frame(&spec, 1.3, &[12, 0, 96]).unwrap().len(), 108);
        }
        let spec = json!({"effect": "lc_color_cycle", "colors": ["#8a5cff", "#ff2030"], "speed": 50, "brightness": 100});
        let frames: Vec<_> = (0..40).map(|i| strip_frame(&spec, i as f64 * 0.1, &[12]).unwrap()).collect();
        assert!(frames.iter().any(|f| f != &frames[0]));
        for f in &frames {
            assert!(f.iter().all(|&c| c == (137, 91, 254) || c == (254, 31, 47)), "{f:?}");
        }
        assert!(strip_frame(&json!({"effect": "breathing"}), 0.0, &[12]).is_none());
        // any brightness, not only L-Connect's steps
        let dim = strip_frame(&json!({"effect": "lc_static", "colors": ["#ff0000"], "brightness": 10}), 0.0, &[12]).unwrap();
        assert!(dim[0].0 > 0 && dim[0].0 < 40, "{:?}", dim[0]);
    }

    #[test]
    fn picked_colours_only() {
        // two picked colours repeat; L-Connect's default third and fourth never show
        let spec = json!({"effect": "wave", "colors": ["#8a5cff", "#ff2030"], "speed": 50, "brightness": 100});
        let (frames, _) = render(&spec, ClLayout { pump: false, fans: 3 }).unwrap();
        for f in &frames {
            // (L-Connect's top brightness scales by 255/256)
            assert!(f.iter().all(|&c| c == (137, 91, 254) || c == (254, 31, 47)), "{f:?}");
        }
    }

    #[test]
    fn every_mode_renders_for_one_to_four_fans() {
        for (key, _, _) in MODES {
            for fans in 1..=4 {
                let spec = json!({"effect": key, "colors": ["#ff0000", "#00ff00", "#0000ff", "#ffff00"], "speed": 50, "brightness": 100});
                let (frames, h) = render(&spec, ClLayout { pump: false, fans }).unwrap_or_else(|| panic!("{key} fans={fans}"));
                assert!(!frames.is_empty() && h >= 100, "{key}");
                assert!(frames.iter().all(|f| f.len() == 24 * fans), "{key}");
            }
        }
    }

    #[test]
    fn parts_mix_and_pump_comes_first() {
        let spec = json!({"effect": "static", "colors": ["#ffffff"],
            "regions": {"hub": {"effect": "static", "colors": ["#ff0000"]}, "ring": {"effect": "lc_meteor", "colors": ["#0000ff"]}}});
        assert!(uses_lc(&spec));
        let (frames, _) = render(&spec, ClLayout { pump: true, fans: 3 }).unwrap();
        assert!(frames.iter().all(|f| f.len() == 24 + 72));
        // the hub stays red; the pump ring takes the whole-device white (L-Connect's
        // Static on the pump, which caps white's current as L-Connect does)
        for f in &frames {
            assert!(f[24..32].iter().all(|&c| c.0 > 0 && c.1 == 0 && c.2 == 0));
            assert!(f[..24].iter().all(|&c| c.0 > 150 && c.0 == c.1 && c.1 == c.2 && c == f[0]), "{:?}", &f[..24]);
        }
        // LConnect's own effects run as their L-Connect equivalent
        assert!(render(&json!({"effect": "meteor"}), ClLayout { pump: false, fans: 3 }).is_some());
        assert!(render(&json!({"effect": "meteor"}), ClLayout { pump: false, fans: 5 }).is_none());
    }
}
