"""USB identifiers and per-model constants."""

from __future__ import annotations

from dataclasses import dataclass

# Wireless dongles (V1 = Nuvoton 0x0416, V2 = CH340-based 0x1A86)
TX_IDS = [(0x0416, 0x8040), (0x1A86, 0xE304)]
RX_IDS = [(0x0416, 0x8041), (0x1A86, 0xE305)]


@dataclass(frozen=True)
class ScreenModel:
    name: str
    # Native (panel) resolution as the firmware expects frames.
    width: int
    height: int
    jpeg_quality: int
    max_payload: int
    max_fps: int
    is_aio: bool = False
    pump_rpm_range: tuple[int, int] | None = None
    # Default orientation the user sees, relative to native (0/90/180/270, clockwise).
    default_rotation: int = 0


LCD_MODELS: dict[tuple[int, int], ScreenModel] = {
    (0x1CBE, 0xA021): ScreenModel("HydroShift II LCD Circle", 480, 480, 85, 153_600, 30, True, (1600, 2500)),
    (0x1CBE, 0xA034): ScreenModel("HydroShift II LCD Square", 480, 480, 85, 153_600, 30, True, (1600, 3200)),
    # The 8.8" panel is natively portrait (480x1920); most people mount it landscape.
    (0x1CBE, 0xA088): ScreenModel("Universal Screen 8.8\"", 480, 1920, 90, 512_000, 30, default_rotation=90),
}

# PIDs the same panels use after switching into "desktop" (virtual monitor) mode.
DESKTOP_MODE_IDS = {
    (0x1A86, 0xAD20): "HydroShift II LCD Circle (desktop mode)",
    (0x1A86, 0xAD22): "HydroShift II LCD Square (desktop mode)",
    (0x1A86, 0xACE1): "Universal Screen 8.8\" (desktop mode)",
    (0x1A86, 0xAD21): "Universal Screen 8.8\" (desktop mode)",
}

# Universal Screen 8.8" ARGB frame (separate USB function on the same cable)
US88_LED_ID = (0x0416, 0x8050)
US88_LED_COUNT = 60  # the USB lighting function exposes 60 addressable LEDs

# Thermalright digital LED controllers (MC-3 Digital RAM cooler and the other
# "Digital" coolers TRCC drives): HID, 64-byte reports, OUT 0x02 / IN 0x81.
THERMALRIGHT_LED_ID = (0x0416, 0x8001)
