// From sgtaziz/lian-li-linux crates/lianli-media/src/rgb/sync_effects/engine.rs (MIT);
// use paths changed.
pub(super) use crate::lcfx::shared::scale;
use crate::lcfx::shared::{is_brightness_off, RgbEffect};

pub(super) type Color = [u8; 3];
pub(super) type Frames = Vec<Vec<Color>>;

pub(super) fn palette(effect: &RgbEffect) -> [Color; 6] {
    let mut colors = [[0; 3]; 6];
    for (target, source) in colors.iter_mut().zip(&effect.colors) {
        *target = crate::lcfx::shared::limit_current(*source, 600);
    }
    colors
}

pub(super) fn brightness(effect: &RgbEffect) -> u16 {
    if is_brightness_off(effect.brightness) {
        0
    } else {
        [0, 64, 128, 192, 255][effect.brightness.min(4) as usize]
    }
}

pub(super) fn solid_frame(leds: usize, color: Color) -> Vec<Color> {
    vec![color; leds]
}
