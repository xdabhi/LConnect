//! L-Connect 3's HydroShift II pump-ring effects (24 LEDs).
//!
//! `classic.rs`, `paths.rs` and `twinkle.rs` are copied unchanged from
//! sgtaziz/lian-li-linux crates/lianli-media/src/rgb/h2 (MIT licence, see
//! LICENSE-lian-li-linux.txt); `render` follows that module's `render`.
mod classic;
mod engine;
mod paths;
mod twinkle;

use crate::lcfx::shared::{is_brightness_off, RgbDirection, RgbEffect, RgbMode};

/// The pump ring's own effects in L-Connect.
pub const MODES: &[RgbMode] = &[
    RgbMode::Rainbow,
    RgbMode::RainbowMorph,
    RgbMode::Static,
    RgbMode::Breathing,
    RgbMode::Runway,
    RgbMode::Meteor,
    RgbMode::TaiChi,
    RgbMode::Twinkle,
    RgbMode::Voice,
    RgbMode::Pump,
    RgbMode::Bounce,
];

/// Frames for the 24-LED pump ring and their interval in hundredths of an RF tick.
/// None for an effect the pump ring has no version of.
pub fn render(effect: &RgbEffect) -> Option<(Vec<Vec<[u8; 3]>>, u32)> {
    let brightness = if is_brightness_off(effect.brightness) { 0 } else { [0, 64, 128, 192, 255][effect.brightness.min(4) as usize] };
    let colors = engine::palette(effect);
    let reverse = matches!(effect.direction, RgbDirection::CounterClockwise);
    let (frames, base) = if effect.disabled || effect.mode == RgbMode::Off {
        (vec![engine::frame()], 2_000)
    } else {
        match effect.mode {
            RgbMode::Rainbow => (classic::rainbow(brightness, reverse), 2_000),
            RgbMode::RainbowMorph => (classic::morph(brightness), 1_100),
            RgbMode::Static => (classic::solid(colors[0], brightness), 2_000),
            RgbMode::Breathing => (classic::breathing(colors[0], brightness), 1_100),
            RgbMode::Runway => (paths::runway(&colors, brightness), 2_000),
            RgbMode::Meteor => (paths::meteor(&colors, brightness, reverse), 2_000),
            RgbMode::TaiChi => (paths::tai_chi(&colors, brightness, reverse), 2_000),
            RgbMode::Twinkle => (twinkle::render(brightness), 2_000),
            RgbMode::Voice => (paths::voice(colors[0], brightness, reverse), 2_000),
            RgbMode::Pump => (paths::pump(colors[0], brightness, reverse), 2_000),
            RgbMode::Bounce => (paths::bounce(&colors, brightness), 2_000),
            _ => return None,
        }
    };
    Some((frames, base * [7, 6, 5, 4, 3][effect.speed.min(4) as usize]))
}
