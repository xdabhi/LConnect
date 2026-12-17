//! USB LCD panels of the "lcd207" family: HydroShift II LCD (Circle/Square)
//! and the 8.8" Universal Screen.
//!
//! Frames are pushed as JPEG behind an encrypted 512-byte header. The HydroShift II
//! pump head shares the same USB pipe for pump/fan control (0xFB), telemetry (0xFA)
//! and its RGB ring (0xFC).
//!
//! Rules carried over from the reference implementation:
//! * Always read the reply and drain leftovers after each command.
//! * Never send a control command while the panel's frame buffer is full.
//! * SyncPumpFan must not be spammed: at most every ~3.6 s unless the target changes.

use crate::devices::wireless::{pump_rpm_to_timer, Rgb};
use crate::ids::ScreenModel;
use crate::proto::{crypto, tinyuz};
use crate::usbio::{sleep_ms, UsbBulk, UsbResult};
use image::{codecs::jpeg::JpegEncoder, codecs::png::PngEncoder, ImageEncoder, RgbImage, RgbaImage};
use parking_lot::Mutex;
use rusb::{Device, GlobalContext};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub const H2_RING_LEDS: usize = 24;
const SYNC_INTERVAL: Duration = Duration::from_millis(3600);

#[derive(Debug, Clone)]
pub struct H2Telemetry {
    pub coolant_temp: u8,
    pub pump_rpm: u32,
    pub fan_rpm: [u32; 3],
    pub at: Instant,
}

pub fn parse_h2_params(reply: Option<&[u8]>) -> Option<H2Telemetry> {
    let r = reply?;
    if r.len() < 32 || r[0] != crypto::CMD_GET_H2_PARAMS {
        return None;
    }
    let be = |i: usize| ((r[i] as u32) << 8) | r[i + 1] as u32;
    Some(H2Telemetry { coolant_temp: r[13], pump_rpm: be(20), fan_rpm: [be(14), be(16), be(18)], at: Instant::now() })
}

fn valid_fw(reply: Option<&[u8]>) -> Option<String> {
    let r = reply?;
    if r.len() < 40 || r[0] != crypto::CMD_GET_VER {
        return None;
    }
    let field = &r[8..40];
    let text = field.split(|&b| b == 0).next().unwrap_or(&[]);
    if !text.is_empty() && text.iter().all(|&b| (32..127).contains(&b)) {
        return Some(String::from_utf8_lossy(text).into_owned());
    }
    None
}

/// Map 0-100 % to the pump's PWM timer via its RPM table.
pub fn h2_pump_pwm(duty_pct: f64, square: bool) -> u16 {
    let (lo, hi) = (1600.0, if square { 3200.0 } else { 2500.0 });
    let rpm = lo + duty_pct.clamp(0.0, 100.0) / 100.0 * (hi - lo);
    pump_rpm_to_timer(rpm.round() as i64, if square { "h2s" } else { "h2c" })
}

pub fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = PngEncoder::new(&mut out).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8);
    out
}

pub fn encode_jpeg(img: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = JpegEncoder::new_with_quality(&mut out, quality).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8);
    out
}

struct SyncState {
    at: Instant,
    pump: i64,
    fans: [u8; 3],
}

pub struct LcdPanel {
    pub model: ScreenModel,
    pub usb: UsbBulk,
    builder: crypto::PacketBuilder,
    firmware: Mutex<Option<String>>,
    initialized: AtomicBool,
    failures: AtomicU32,
    // HydroShift II only
    pub square: bool,
    /// True when the AIO is driven over RF instead.
    pub wireless_mode: AtomicBool,
    last_sync: Mutex<Option<SyncState>>,
    telemetry: Mutex<Option<H2Telemetry>>,
    ring_payload: Mutex<Option<Vec<u8>>>,
}

impl LcdPanel {
    pub fn open(dev: &Device<GlobalContext>, model: ScreenModel) -> UsbResult<Self> {
        Ok(LcdPanel {
            model,
            usb: UsbBulk::new(dev, model.name)?,
            builder: crypto::PacketBuilder::new(),
            firmware: Mutex::new(None),
            initialized: AtomicBool::new(false),
            failures: AtomicU32::new(0),
            square: model.name.contains("Square"),
            wireless_mode: AtomicBool::new(false),
            last_sync: Mutex::new(None),
            telemetry: Mutex::new(None),
            ring_payload: Mutex::new(None),
        })
    }

    pub fn id(&self) -> String {
        self.usb.location.key()
    }
    pub fn is_aio(&self) -> bool {
        self.model.is_aio
    }
    pub fn firmware(&self) -> Option<String> {
        self.firmware.lock().clone()
    }
    pub fn close(&self) {
        self.usb.close();
    }
    /// The last pump-head reading, without asking the device.
    pub fn cached_telemetry(&self) -> Option<H2Telemetry> {
        self.telemetry.lock().clone()
    }

    fn cmd(&self, header: &[u8], reply_timeout_ms: u64) -> UsbResult<Option<Vec<u8>>> {
        self.usb.exchange(header, 2000, reply_timeout_ms)
    }

    fn query_level(&self) -> Option<u8> {
        let reply = self.cmd(&self.builder.query_block(), 500).ok().flatten()?;
        if reply.is_empty() || [crypto::CMD_GET_H2_PARAMS, crypto::CMD_SYNC_PUMP_FAN, crypto::CMD_PUSH_RGB_DATA].contains(&reply[0]) {
            return None;
        }
        reply.get(8).copied()
    }

    pub fn wait_buffer(&self, threshold: u8, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.query_level() {
                None => return,
                Some(l) if l <= threshold => return,
                _ => sleep_ms(50),
            }
        }
    }

    pub fn initialize(&self) -> UsbResult<()> {
        let _g = self.usb.lock();
        self.usb.flush();
        self.cmd(&self.builder.stop_play(), 300)?;
        if self.is_aio() {
            // wake preamble: the H2 ignores control until StopPlay/StopClock/GetVer
            sleep_ms(150);
            self.cmd(&self.builder.stop_clock(), 300)?;
            sleep_ms(150);
        }
        if let Some(fw) = valid_fw(self.cmd(&self.builder.get_ver(), 1000)?.as_deref()) {
            *self.firmware.lock() = Some(fw);
        }
        if let Err(e) = self.cmd(&self.builder.frame_rate(30), 1000) {
            log::warn!("{}: frame rate: {e}", self.model.name);
        }
        self.cmd(&self.builder.sync_clock(2), 1000)?;
        self.cmd(&self.builder.stop_clock(), 1000)?;
        self.clear_layers()?;
        self.initialized.store(true, Ordering::SeqCst);
        log::info!("{} ready (firmware {})", self.model.name, self.firmware().unwrap_or_else(|| "?".into()));
        Ok(())
    }

    fn clear_layers(&self) -> UsbResult<()> {
        let (w, h) = (self.model.width, self.model.height);
        let png = encode_png(&RgbaImage::new(w, h));
        let mut pkt = self.builder.png(png.len());
        pkt.extend_from_slice(&png);
        self.usb.exchange(&pkt, 2000, 2000)?;
        let jpg = encode_jpeg(&RgbImage::new(w, h), self.model.jpeg_quality);
        let mut pkt = self.builder.jpeg(jpg.len());
        pkt.extend_from_slice(&jpg);
        self.usb.exchange(&pkt, 2000, 2000)?;
        Ok(())
    }

    pub fn recover(&self) -> UsbResult<()> {
        log::warn!("{}: recovering USB connection", self.model.name);
        self.initialized.store(false, Ordering::SeqCst);
        self.usb.reopen()?;
        self.initialize()
    }

    /// Encode a native-resolution image as JPEG within the panel's payload limit.
    pub fn encode(&self, img: &RgbImage) -> Vec<u8> {
        let resized;
        let img = if img.dimensions() != (self.model.width, self.model.height) {
            resized = image::imageops::resize(img, self.model.width, self.model.height, image::imageops::FilterType::Lanczos3);
            &resized
        } else {
            img
        };
        let mut quality = self.model.jpeg_quality as i32;
        loop {
            let data = encode_jpeg(img, quality as u8);
            if data.len() + 512 <= self.model.max_payload || quality <= 40 {
                return data;
            }
            quality -= 10;
        }
    }

    pub fn push_jpeg(&self, jpeg: &[u8]) -> UsbResult<()> {
        if !self.initialized.load(Ordering::SeqCst) {
            self.initialize()?;
        }
        let mut packet = self.builder.jpeg(jpeg.len());
        packet.extend_from_slice(jpeg);
        let res = (|| -> UsbResult<()> {
            let _g = self.usb.lock();
            let reply = self.usb.exchange(&packet, 2000, 2000)?;
            if let Some(r) = reply {
                if !r.is_empty() && ![0xFA, 0xFB, 0xFC].contains(&r[0]) && r.len() > 8 && r[8] > 3 {
                    self.wait_buffer(2, Duration::from_secs(5));
                }
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                self.failures.store(0, Ordering::SeqCst);
                Ok(())
            }
            Err(e) => {
                if self.failures.fetch_add(1, Ordering::SeqCst) + 1 > 3 {
                    return Err(e);
                }
                self.recover()
            }
        }
    }

    pub fn push_image(&self, img: &RgbImage) -> UsbResult<()> {
        let data = self.encode(img);
        self.push_jpeg(&data)
    }

    pub fn set_brightness(&self, value: i64) -> UsbResult<()> {
        let _g = self.usb.lock();
        self.wait_buffer(2, Duration::from_secs(5));
        self.cmd(&self.builder.brightness(value), 1000)?;
        Ok(())
    }

    // -- HydroShift II pump head ------------------------------------------

    pub fn telemetry(&self, max_age: Duration) -> Option<H2Telemetry> {
        if let Some(t) = self.telemetry.lock().as_ref() {
            if t.at.elapsed() < max_age {
                return Some(t.clone());
            }
        }
        let res = (|| -> UsbResult<()> {
            let _g = self.usb.lock();
            self.wait_buffer(2, Duration::from_secs(1));
            for _ in 0..2 {
                // a late reply to another command may arrive first
                let reply = self.cmd(&self.builder.get_h2_params(), 1000)?;
                if let Some(p) = parse_h2_params(reply.as_deref()) {
                    *self.telemetry.lock() = Some(p);
                    break;
                }
            }
            Ok(())
        })();
        if let Err(e) = res {
            log::debug!("H2 telemetry failed: {e}");
        }
        self.telemetry.lock().clone()
    }

    /// Pump 0-100 %, fans 0-255. Returns true if a packet went out.
    pub fn set_cooling(&self, pump_pct: f64, fan_duties: [u8; 3]) -> UsbResult<bool> {
        if self.wireless_mode.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let pump_key = (pump_pct * 2.55).round() as i64;
        let now = Instant::now();
        if let Some(last) = self.last_sync.lock().as_ref() {
            let changed = |a: i64, b: i64| (a - b).abs() >= 8 || (b == 255 && a != 255);
            if now.duration_since(last.at) < SYNC_INTERVAL
                && !changed(last.pump, pump_key)
                && !last.fans.iter().zip(fan_duties.iter()).any(|(&a, &b)| changed(a as i64, b as i64))
            {
                return Ok(false);
            }
        }
        let header = self.builder.sync_pump_fan(h2_pump_pwm(pump_pct, self.square), fan_duties[0], fan_duties[1], fan_duties[2]);
        {
            let _g = self.usb.lock();
            self.wait_buffer(2, Duration::from_secs(1));
            self.usb.write_full(&header, 1000)?;
            let _ = self.usb.read(512, 250)?;
            self.usb.flush();
        }
        *self.last_sync.lock() = Some(SyncState { at: now, pump: pump_key, fans: fan_duties });
        Ok(true)
    }

    /// Upload a looping animation to the 24-LED pump ring (wired mode only).
    pub fn set_ring(&self, frames: &[Vec<Rgb>], interval_ticks: u8) -> UsbResult<()> {
        if self.wireless_mode.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(frames.len() * H2_RING_LEDS * 3);
        for f in frames {
            for i in 0..H2_RING_LEDS {
                let (r, g, b) = f.get(i).copied().unwrap_or((0, 0, 0));
                raw.extend_from_slice(&[r, g, b]);
            }
        }
        let mut key = raw.clone();
        key.push(interval_ticks);
        if self.ring_payload.lock().as_deref() == Some(&key[..]) {
            return Ok(());
        }
        let mut payload = tinyuz::compress(&raw);
        payload.extend_from_slice(&(frames.len() as u16).to_be_bytes());
        payload.push(interval_ticks.max(1));
        payload.push(H2_RING_LEDS as u8);
        let mut packet = self.builder.push_rgb_data(payload.len());
        packet.extend_from_slice(&payload);
        {
            let _g = self.usb.lock();
            self.wait_buffer(2, Duration::from_secs(2));
            for header in [self.builder.stop_play(), self.builder.stop_clock()] {
                self.usb.write_full(&header, 1000)?;
                let _ = self.usb.read(512, 300)?;
            }
            self.usb.write_full(&packet, 1000)?;
            let _ = self.usb.read(512, 100)?;
            // The panel goes silent after a ring upload until the handle is reopened.
            let deadline = Instant::now() + Duration::from_secs(10);
            self.usb.reopen()?;
            self.usb.flush();
            while Instant::now() < deadline {
                self.usb.write_full(&self.builder.get_ver(), 1000)?;
                if valid_fw(self.usb.read(512, 500)?.as_deref()).is_some() {
                    break;
                }
                sleep_ms(250);
            }
            self.initialized.store(false, Ordering::SeqCst);
        }
        *self.ring_payload.lock() = Some(key);
        self.initialize()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_parse() {
        let mut r = vec![0u8; 32];
        r[0] = 0xFA;
        r[13] = 33;
        r[14] = 0x07;
        r[15] = 0xD0;
        r[20] = 0x0C;
        r[21] = 0x80;
        let t = parse_h2_params(Some(&r)).unwrap();
        assert_eq!(t.coolant_temp, 33);
        assert_eq!(t.fan_rpm[0], 2000);
        assert_eq!(t.pump_rpm, 3200);
        assert!(parse_h2_params(Some(&r[..20])).is_none());
    }

    #[test]
    fn pump_pwm_ends() {
        assert_eq!(h2_pump_pwm(0.0, false), 1500);
        assert_eq!(h2_pump_pwm(100.0, true), 0);
    }
}
