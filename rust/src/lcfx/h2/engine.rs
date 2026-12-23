// From sgtaziz/lian-li-linux crates/lianli-media/src/rgb/h2/engine.rs (MIT); use paths changed.
use crate::lcfx::shared::RgbEffect;

pub(super) type Color = [u8; 3];

pub(super) fn scale(color: Color, factor: u8) -> Color {
    crate::lcfx::shared::scale(color, u16::from(factor))
}

pub(super) fn palette(effect: &RgbEffect) -> [Color; 4] {
    let mut colors = [[255, 0, 0], [0, 0, 255], [0, 255, 0], [255, 255, 0]];
    if effect.colors.iter().flatten().any(|&channel| channel != 0) {
        for (target, source) in colors.iter_mut().zip(&effect.colors) {
            *target = clamp_color(*source);
        }
    }
    colors
}

fn clamp_color(color: Color) -> Color {
    crate::lcfx::shared::limit_current(color, 570)
}

pub(super) fn frame() -> Vec<Color> {
    vec![[0; 3]; 24]
}
