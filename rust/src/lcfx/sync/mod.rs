//! L-Connect 3's Sync lighting effects: one effect drawn along a single line of LEDs
//! that runs through several devices in the order the user sets.
//!
//! `classic.rs`, `color_chases.rs` and `pulses_waves.rs` are copied unchanged from
//! sgtaziz/lian-li-linux crates/lianli-media/src/rgb/sync_effects (MIT licence, see
//! LICENSE-lian-li-linux.txt); `render` follows that module's `render`.
mod classic;
mod color_chases;
mod engine;
mod pulses_waves;

use crate::lcfx::shared::{Animation, RgbDirection, RgbEffect, RgbMode};

/// Effects that flow along the whole line (L-Connect's Sync list, less Rainbow Morph
/// and Twinkle, which each device draws itself).
pub fn render(effect: &RgbEffect, logical_leds: usize) -> Option<Animation> {
    if !(24..=720).contains(&logical_leds) || effect.speed > 4 {
        return None;
    }
    if effect.mode == RgbMode::Stack && color_chases::stack_frame_count(logical_leds) > 4096 {
        return None;
    }
    if !matches!(
        effect.mode,
        RgbMode::Rainbow | RgbMode::Static | RgbMode::Breathing | RgbMode::Runway | RgbMode::Meteor | RgbMode::Stack
            | RgbMode::ColorCycle | RgbMode::CoverCycle | RgbMode::Wave | RgbMode::MeteorShower | RgbMode::Disco
            | RgbMode::BlowUp | RgbMode::HeartBeat | RgbMode::Warning | RgbMode::SeaFlow | RgbMode::Ripple | RgbMode::Echo
    ) {
        return None;
    }
    let base_interval = if matches!(
        effect.mode,
        RgbMode::HeartBeat | RgbMode::Warning | RgbMode::SeaFlow | RgbMode::Ripple
    ) {
        18
    } else {
        12
    };
    let interval_hundredths = base_interval * [7, 6, 5, 4, 3][effect.speed as usize] * 100;
    if effect.disabled {
        return Some(Animation {
            frames: vec![vec![[0; 3]; logical_leds]],
            interval_hundredths,
            secondary: None,
        });
    }

    let colors = engine::palette(effect);
    let bright = engine::brightness(effect);
    let reverse = matches!(effect.direction, RgbDirection::CounterClockwise);
    let frames = match effect.mode {
        RgbMode::Rainbow => classic::rainbow(logical_leds, bright, reverse),
        RgbMode::Static => classic::static_color(logical_leds, colors[0], bright),
        RgbMode::Breathing => classic::breathing(logical_leds, colors[0], bright),
        RgbMode::Runway => classic::runway(logical_leds, &colors, bright),
        RgbMode::Meteor => classic::meteor(logical_leds, colors[0], bright, reverse),
        RgbMode::Stack => color_chases::stack(logical_leds, colors[0], bright, reverse),
        RgbMode::ColorCycle => color_chases::color_cycle(logical_leds, &colors, bright, reverse),
        RgbMode::CoverCycle => color_chases::cover_cycle(logical_leds, &colors, bright, reverse),
        RgbMode::Wave => color_chases::wave(logical_leds, colors[0], bright, reverse),
        RgbMode::MeteorShower => {
            color_chases::meteor_shower(logical_leds, &colors, bright, reverse)
        }
        RgbMode::Disco => pulses_waves::disco(logical_leds, &colors, bright, reverse),
        RgbMode::BlowUp => pulses_waves::blow_up(logical_leds, &colors, bright),
        RgbMode::HeartBeat => pulses_waves::heart_beat(logical_leds, &colors, bright),
        RgbMode::Warning => pulses_waves::warning(logical_leds, &colors, bright),
        RgbMode::SeaFlow => pulses_waves::sea_flow(logical_leds, colors[0], bright, reverse),
        RgbMode::Ripple => pulses_waves::ripple(logical_leds, &colors, bright),
        RgbMode::Echo => pulses_waves::echo(logical_leds, &colors, bright),
        _ => unreachable!(),
    };
    Some(Animation {
        frames,
        interval_hundredths,
        secondary: None,
    })
}

