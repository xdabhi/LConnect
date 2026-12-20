//! USB identifiers and per-model constants.

/// Wireless dongles (V1 = Nuvoton 0x0416, V2 = CH340-based 0x1A86)
pub const TX_IDS: &[(u16, u16)] = &[(0x0416, 0x8040), (0x1A86, 0xE304)];
pub const RX_IDS: &[(u16, u16)] = &[(0x0416, 0x8041), (0x1A86, 0xE305)];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenModel {
    pub name: &'static str,
    /// Native (panel) resolution as the firmware expects frames.
    pub width: u32,
    pub height: u32,
    pub jpeg_quality: u8,
    pub max_payload: usize,
    pub max_fps: u32,
    pub is_aio: bool,
    pub pump_rpm_range: Option<(u32, u32)>,
    /// Default orientation the user sees, relative to native (0/90/180/270, clockwise).
    pub default_rotation: u32,
}

pub const LCD_MODELS: &[((u16, u16), ScreenModel)] = &[
    ((0x1CBE, 0xA021), ScreenModel { name: "HydroShift II LCD Circle", width: 480, height: 480, jpeg_quality: 85, max_payload: 153_600, max_fps: 30, is_aio: true, pump_rpm_range: Some((1600, 2500)), default_rotation: 0 }),
    ((0x1CBE, 0xA034), ScreenModel { name: "HydroShift II LCD Square", width: 480, height: 480, jpeg_quality: 85, max_payload: 153_600, max_fps: 30, is_aio: true, pump_rpm_range: Some((1600, 3200)), default_rotation: 0 }),
    // The 8.8" panel is natively portrait (480x1920); most people mount it landscape.
    ((0x1CBE, 0xA088), ScreenModel { name: "Universal Screen 8.8\"", width: 480, height: 1920, jpeg_quality: 90, max_payload: 512_000, max_fps: 30, is_aio: false, pump_rpm_range: None, default_rotation: 90 }),
];

/// PIDs the same panels use after switching into "desktop" (virtual monitor) mode.
pub const DESKTOP_MODE_IDS: &[((u16, u16), &str)] = &[
    ((0x1A86, 0xAD20), "HydroShift II LCD Circle (desktop mode)"),
    ((0x1A86, 0xAD22), "HydroShift II LCD Square (desktop mode)"),
    ((0x1A86, 0xACE1), "Universal Screen 8.8\" (desktop mode)"),
    ((0x1A86, 0xAD21), "Universal Screen 8.8\" (desktop mode)"),
];

/// Universal Screen 8.8" ARGB frame (separate USB function on the same cable)
pub const US88_LED_ID: (u16, u16) = (0x0416, 0x8050);
/// The USB lighting function exposes 60 addressable LEDs
pub const US88_LED_COUNT: usize = 60;

/// Thermalright digital LED controllers (MC-3 Digital RAM cooler): HID, 64-byte
/// reports, OUT 0x02 / IN 0x81.
pub const THERMALRIGHT_LED_ID: (u16, u16) = (0x0416, 0x8001);

/// RGB controller on NZXT motherboards (N7 B850): HID, 512-byte reports,
/// OUT 0x02 / IN 0x81. See devices/nzxt.rs.
pub const NZXT_BOARD_RGB_IDS: &[((u16, u16), &str)] = &[((0x1E71, 0x2026), "NZXT N7 B850")];
