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
    if let Some(m) = MODES.iter().find(|m| m.0 == effect) {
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
    MODES.iter().find(|m| m.0 == key).map(|m| m.2)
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
    let pump = layout.pump.then(|| {
        let mut p = effects::part_spec(spec, "pump");
        if let Some(name) = p.s("effect").filter(|e| is_lc(e)).map(fallback) {
            p["effect"] = Value::from(name);
        }
        p
    });
    let frames = anim
        .frames
        .iter()
        .enumerate()
        .map(|(k, f)| {
            let mut out: Vec<Rgb> = Vec::with_capacity(layout.led_count());
            if let Some(p) = &pump {
                let t = k as f64 * hundredths as f64 / 160_000.0;
                out.extend(if p.s("effect") == Some("none") { vec![(0, 0, 0); 24] } else { effects::frame(p, t, &[24]) });
            }
            out.extend(f.iter().map(|c| (c[0], c[1], c[2])));
            out
        })
        .collect();
    Some((frames, hundredths))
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
        // the hub stays red; the pump ring takes the whole-device white
        for f in &frames {
            assert!(f[24..32].iter().all(|&c| c.0 > 0 && c.1 == 0 && c.2 == 0));
            assert!(f[..24].iter().all(|&c| c == (255, 255, 255)));
        }
        // LConnect's own effects run as their L-Connect equivalent
        assert!(render(&json!({"effect": "meteor"}), ClLayout { pump: false, fans: 3 }).is_some());
        assert!(render(&json!({"effect": "meteor"}), ClLayout { pump: false, fans: 5 }).is_none());
    }
}
