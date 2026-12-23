//! The few types and helpers the vendored CL engine expects from the rest of
//! sgtaziz/lian-li-linux (lianli-shared's rgb module and lianli-media's colour
//! helpers), cut down to what it uses.

pub type Color = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RgbMode {
    Off,
    #[default]
    Static,
    Rainbow,
    RainbowMorph,
    Breathing,
    Runway,
    Meteor,
    Twinkle,
    TaiChi,
    ColorCycle,
    MopUp,
    MeteorRainbow,
    ColorfulMeteor,
    Lottery,
    Warning,
    Voice,
    Mixing,
    Tide,
    Scan,
    DoubleMeteor,
    MeteorContest,
    MeteorMix,
    ReturnArc,
    DoubleArc,
    Door,
    HeartBeat,
    HeartBeatRunway,
    Disco,
    ElectricCurrent,
    Reflect,
    GradientRibbon,
    Wing,
    Drumming,
    Boomerang,
    CandyBox,
    /// Pump-ring only.
    Pump,
    Bounce,
    /// Sync lighting only.
    Stack,
    CoverCycle,
    Wave,
    MeteorShower,
    BlowUp,
    SeaFlow,
    Ripple,
    Echo,
    /// Not a CL mode; keeps the engine's catch-all match arms meaningful.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RgbDirection {
    #[default]
    Clockwise,
    CounterClockwise,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RgbScope {
    #[default]
    All,
    Center,
    Outer,
    Other,
}

pub const BRIGHTNESS_OFF: u8 = 255;

pub fn is_brightness_off(brightness: u8) -> bool {
    brightness == BRIGHTNESS_OFF
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RgbEffect {
    pub mode: RgbMode,
    /// Up to 4 colours.
    pub colors: Vec<[u8; 3]>,
    /// 0-4, slowest to fastest.
    pub speed: u8,
    /// 0-4, dimmest to brightest (or BRIGHTNESS_OFF).
    pub brightness: u8,
    pub direction: RgbDirection,
    pub scope: RgbScope,
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbRegionConfig {
    pub effect: RgbEffect,
    pub flip: bool,
}

pub struct Animation {
    pub frames: Vec<Vec<[u8; 3]>>,
    /// Frame interval in hundredths of an RF tick (1/160 ms each).
    pub interval_hundredths: u32,
    #[allow(dead_code)]
    pub secondary: Option<()>,
}

pub(crate) fn scale(color: Color, factor: u16) -> Color {
    color.map(|channel| ((u16::from(channel) * factor) >> 8) as u8)
}

pub(crate) fn limit_current(mut color: Color, channel_sum_limit: u16) -> Color {
    while color.iter().map(|&channel| u16::from(channel)).sum::<u16>() > channel_sum_limit {
        color = color.map(|channel| (f64::from(channel) * 0.95) as u8);
    }
    color
}
