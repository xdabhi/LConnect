//! RGB controller on NZXT motherboards: the N7 B850 (USB 1e71:2026).
//!
//! It drives the board's RGB/ARGB headers ("channels"). OpenRGB 1.1 doesn't
//! know it, and its NZXT Hue 2 driver speaks the older 64-byte protocol, which
//! this chip ignores. Read from a USB capture of NZXT CAM (Dec 2026); the same
//! commands are OpenRGB's newer "2024 Plus" ones (Kraken 2024 Plus), with
//! 512-byte HID reports on OUT 0x02 / IN 0x81:
//!
//! - colours: `26 04 <channel mask> 00` + GRB bytes, one triple per LED
//! - show them: `26 06 <channel mask> 00 01 00 00 <led count> 00 00 80 00 32 00 00 01`
//!
//! - live frames: `26 14 <mask> <mask>` + GRB bytes (OpenRGB's "direct" packet for
//!   the 2024 Plus protocol). Moving effects use this: re-sending the static pair
//!   above every frame makes the chip replay its own fill-in and fade each time.
//!
//! The chip answers each with `ff 01 ...` carrying the command in bytes 14-15.
//! It can't tell how many LEDs a plain ARGB strip has, so the count is set by
//! the user (NZXT CAM sent 96 for Alpha's 12-strip sleeve). Brightness is done
//! by scaling the colours, as CAM does. Channels with no LEDs set are never
//! written to, so they keep whatever CAM or the firmware gave them.

use crate::devices::wireless::Rgb;
use crate::usbio::{UsbBulk, UsbResult};
use parking_lot::Mutex;
use rusb::{Device, GlobalContext};

pub const PACKET: usize = 512;
pub const CHANNELS: usize = 6;
/// LEDs that fit one colour packet: (512 - 4) / 3.
pub const MAX_LEDS: usize = (PACKET - 4) / 3;
const EP_OUT: u8 = 0x02;
const EP_IN: u8 = 0x81;

/// The colour packet for one channel.
pub fn colors_packet(channel: usize, colors: &[Rgb]) -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[0] = 0x26;
    p[1] = 0x04;
    p[2] = 1 << channel;
    for (i, &(r, g, b)) in colors.iter().take(MAX_LEDS).enumerate() {
        p[4 + 3 * i..7 + 3 * i].copy_from_slice(&[g, r, b]);
    }
    p
}

/// One frame of a moving effect, shown at once with no transition.
pub fn direct_packet(channel: usize, colors: &[Rgb]) -> [u8; PACKET] {
    let mut p = colors_packet(channel, colors);
    p[1] = 0x14;
    p[3] = 1 << channel;
    p
}

/// The packet that shows the colours just sent, as a static effect.
pub fn apply_packet(channel: usize, leds: usize) -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[0] = 0x26;
    p[1] = 0x06;
    p[2] = 1 << channel;
    p[4] = 0x01; // static
    p[7] = leds.min(MAX_LEDS) as u8;
    p[0x0A] = 0x80;
    p[0x0C] = 0x32;
    p[0x0F] = 0x01;
    p
}

pub struct NzxtRgb {
    pub usb: UsbBulk,
    pub name: String,
    leds: Mutex<[usize; CHANNELS]>,
    last: Mutex<[Option<Vec<Rgb>>; CHANNELS]>,
}

impl NzxtRgb {
    pub fn open(dev: &Device<GlobalContext>, name: &str) -> UsbResult<Self> {
        Ok(NzxtRgb { usb: UsbBulk::with_endpoints(dev, name, 0, EP_OUT, EP_IN)?, name: name.to_string(), leds: Mutex::new([0; CHANNELS]), last: Mutex::new(Default::default()) })
    }

    pub fn id(&self) -> String {
        self.usb.location.key()
    }

    pub fn close(&self) {
        self.usb.close();
    }

    pub fn zones(&self) -> Vec<usize> {
        self.leds.lock().to_vec()
    }

    pub fn zone_name(channel: usize) -> String {
        format!("Channel {}", channel + 1)
    }

    /// LED counts per channel (missing entries count as 0).
    pub fn set_zones(&self, counts: &[usize]) {
        let mut l = self.leds.lock();
        for (i, slot) in l.iter_mut().enumerate() {
            *slot = counts.get(i).copied().unwrap_or(0).min(MAX_LEDS);
        }
    }

    /// Colours for every channel back to back, as `zones()` lays them out.
    /// `force` sends even when a channel's colours haven't changed.
    /// `live` sends them as frames of a moving effect (no fade between frames).
    pub fn show(&self, colors: &[Rgb], force: bool, live: bool) -> UsbResult<()> {
        let counts = self.zones();
        let mut start = 0;
        for (ch, &n) in counts.iter().enumerate() {
            if n == 0 {
                continue;
            }
            let mut c: Vec<Rgb> = colors.iter().skip(start).take(n).copied().collect();
            c.resize(n, (0, 0, 0));
            start += n;
            if !force && self.last.lock()[ch].as_ref() == Some(&c) {
                continue;
            }
            if self.send(ch, &c, live).is_err() {
                self.usb.reopen()?;
                self.send(ch, &c, live)?;
            }
            self.last.lock()[ch] = Some(c);
        }
        Ok(())
    }

    /// Write raw packets (for `lconnect nzxt-test`).
    pub fn write_raw(&self, packets: &[[u8; PACKET]]) -> UsbResult<()> {
        let _g = self.usb.lock();
        for pkt in packets {
            self.usb.write(pkt, 1000)?;
            let _ = self.usb.read(PACKET, 20);
        }
        Ok(())
    }

    fn send(&self, channel: usize, colors: &[Rgb], live: bool) -> UsbResult<()> {
        let _g = self.usb.lock();
        let packets = if live { vec![direct_packet(channel, colors)] } else { vec![colors_packet(channel, colors), apply_packet(channel, colors.len())] };
        for pkt in packets {
            self.usb.write(&pkt, 1000)?;
            // take the chip's acknowledgement off the endpoint
            let _ = self.usb.read(PACKET, if live { 10 } else { 50 });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn packets_match_nzxt_cam() {
        // NZXT CAM, channel 5 (mask 0x10), 96 LEDs, red
        let red = colors_packet(4, &vec![(255, 0, 0); 96]);
        assert_eq!(hex(&red[..10]), "2604100000ff0000ff00");
        assert_eq!(red[4 + 3 * 95 + 1], 0xff);
        assert!(red[4 + 3 * 96..].iter().all(|&b| b == 0));
        // pink as CAM sent it: 00 ff 50 (G R B)
        assert_eq!(hex(&colors_packet(4, &[(255, 0, 0x50)])[4..7]), "00ff50");
        assert_eq!(hex(&apply_packet(4, 96)[..16]), "26061000010000600000800032000001");
        assert!(apply_packet(4, 96)[16..].iter().all(|&b| b == 0));
        assert_eq!(MAX_LEDS, 169);
    }
}
