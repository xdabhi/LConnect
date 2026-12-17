//! ARGB frame of the 8.8" Universal Screen (USB 0416:8050).
//!
//! Streamed per-LED: 64-byte packets `[0x11, led_offset, 0, 0] + 20 x RGB`.
//! The ring holds the last frame, so effects are animated from the host.

use crate::devices::wireless::Rgb;
use crate::ids::US88_LED_COUNT;
use crate::usbio::{UsbBulk, UsbResult};
use rusb::{Device, GlobalContext};

const CMD_SET_LEDS: u8 = 0x11;
const LEDS_PER_PACKET: usize = 20;

pub struct LedRing {
    pub usb: UsbBulk,
    pub name: String,
    pub led_count: usize,
}

impl LedRing {
    pub fn open(dev: &Device<GlobalContext>) -> UsbResult<Self> {
        let name = "Universal Screen 8.8\" ARGB".to_string();
        Ok(LedRing { usb: UsbBulk::new(dev, &name)?, name, led_count: US88_LED_COUNT })
    }

    pub fn id(&self) -> String {
        self.usb.location.key()
    }

    pub fn close(&self) {
        self.usb.close();
    }

    pub fn show(&self, colors: &[Rgb]) -> UsbResult<()> {
        let mut c: Vec<Rgb> = colors.iter().take(self.led_count).copied().collect();
        c.resize(self.led_count, (0, 0, 0));
        if self.send(&c).is_err() {
            self.usb.reopen()?;
            self.send(&c)?;
        }
        Ok(())
    }

    fn send(&self, colors: &[Rgb]) -> UsbResult<()> {
        let _g = self.usb.lock();
        let mut start = 0;
        while start < self.led_count {
            let mut pkt = [0u8; 64];
            pkt[0] = CMD_SET_LEDS;
            pkt[1] = start as u8;
            for (i, &(r, g, b)) in colors[start..(start + LEDS_PER_PACKET).min(colors.len())].iter().enumerate() {
                pkt[4 + 3 * i..7 + 3 * i].copy_from_slice(&[r, g, b]);
            }
            self.usb.write(&pkt, 1000)?;
            start += LEDS_PER_PACKET;
        }
        Ok(())
    }
}
