//! Command headers for Lian Li USB-bulk LCD panels (VID 0x1CBE).
//!
//! Every command to the HydroShift II LCD, the 8.8" Universal Screen and the
//! other "lcd207"-family panels starts with a 512-byte header: a 500-byte
//! plaintext block encrypted with DES-CBC (key = IV = b"slv3tuzx", PKCS#7
//! padding -> 504 bytes), zero padded, with the trailer bytes 0xA1 0x1A.
//! Payloads (JPEG frames, RGB data) follow the header in the same transfer.
//!
//! Plaintext layout:
//!     [0]     command
//!     [2..4]  0x1A 0x6D
//!     [4..8]  millisecond timestamp, little endian, strictly increasing
//!     [8..]   command parameters

use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use chrono::{Datelike, Timelike};
use parking_lot::Mutex;
use std::time::Instant;

type DesCbcEnc = cbc::Encryptor<des::Des>;
type DesCbcDec = cbc::Decryptor<des::Des>;

pub const DES_KEY: &[u8; 8] = b"slv3tuzx";

pub const CMD_GET_VER: u8 = 0x0A;
pub const CMD_REBOOT: u8 = 0x0B;
pub const CMD_ROTATE: u8 = 0x0D;
pub const CMD_BRIGHTNESS: u8 = 0x0E;
pub const CMD_FRAME_RATE: u8 = 0x0F;
pub const CMD_GET_H264_BLOCK: u8 = 0x11;
pub const CMD_SET_CLOCK: u8 = 0x33;
pub const CMD_STOP_CLOCK: u8 = 0x34;
pub const CMD_PUSH_JPG: u8 = 0x65;
pub const CMD_PUSH_PNG: u8 = 0x66;
pub const CMD_CLEAR_PNG: u8 = 0x67;
pub const CMD_START_PLAY: u8 = 0x79;
pub const CMD_QUERY_BLOCK: u8 = 0x7A;
pub const CMD_STOP_PLAY: u8 = 0x7B;
// HydroShift II AIO control
pub const CMD_GET_H2_PARAMS: u8 = 0xFA;
pub const CMD_SYNC_PUMP_FAN: u8 = 0xFB;
pub const CMD_PUSH_RGB_DATA: u8 = 0xFC;

pub const HEADER_SIZE: usize = 512;

/// CRC-16/XMODEM (poly 0x1021, init 0).
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

pub struct PacketBuilder {
    start: Instant,
    last_ts: Mutex<u32>,
}

impl Default for PacketBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketBuilder {
    pub fn new() -> Self {
        PacketBuilder { start: Instant::now(), last_ts: Mutex::new(0) }
    }

    fn timestamp(&self) -> u32 {
        let mut last = self.last_ts.lock();
        let raw = (self.start.elapsed().as_millis() & 0xFFFF_FFFF) as u32;
        let ts = if raw <= *last { last.wrapping_add(1) } else { raw };
        *last = ts;
        ts
    }

    pub fn build(&self, command: u8, params: &[u8]) -> Vec<u8> {
        let mut plain = [0u8; 500];
        plain[0] = command;
        plain[2] = 0x1A;
        plain[3] = 0x6D;
        plain[4..8].copy_from_slice(&self.timestamp().to_le_bytes());
        let n = params.len().min(492);
        plain[8..8 + n].copy_from_slice(&params[..n]);
        let enc = DesCbcEnc::new(DES_KEY.into(), DES_KEY.into()).encrypt_padded_vec_mut::<Pkcs7>(&plain);
        debug_assert_eq!(enc.len(), 504);
        let mut out = vec![0u8; HEADER_SIZE];
        out[..504].copy_from_slice(&enc);
        out[510] = 0xA1;
        out[511] = 0x1A;
        out
    }

    pub fn get_ver(&self) -> Vec<u8> {
        self.build(CMD_GET_VER, &[])
    }
    pub fn jpeg(&self, size: usize) -> Vec<u8> {
        self.build(CMD_PUSH_JPG, &(size as u32).to_be_bytes())
    }
    pub fn png(&self, size: usize) -> Vec<u8> {
        self.build(CMD_PUSH_PNG, &(size as u32).to_be_bytes())
    }
    pub fn brightness(&self, value: i64) -> Vec<u8> {
        self.build(CMD_BRIGHTNESS, &[value.clamp(0, 100) as u8])
    }
    pub fn rotation(&self, value: u8) -> Vec<u8> {
        self.build(CMD_ROTATE, &[value & 3])
    }
    pub fn frame_rate(&self, fps: u32) -> Vec<u8> {
        self.build(CMD_FRAME_RATE, &[fps.clamp(1, 255) as u8])
    }
    pub fn stop_play(&self) -> Vec<u8> {
        self.build(CMD_STOP_PLAY, &[])
    }
    pub fn stop_clock(&self) -> Vec<u8> {
        self.build(CMD_STOP_CLOCK, &[0])
    }
    pub fn query_block(&self) -> Vec<u8> {
        self.build(CMD_QUERY_BLOCK, &[])
    }
    pub fn sync_clock(&self, mode: u8) -> Vec<u8> {
        let now = chrono::Local::now();
        let y = now.year() as u16;
        self.build(
            CMD_SET_CLOCK,
            &[(y >> 8) as u8, y as u8, now.month() as u8, now.day() as u8, now.hour() as u8, now.minute() as u8, now.second() as u8, mode],
        )
    }
    pub fn get_h2_params(&self) -> Vec<u8> {
        self.build(CMD_GET_H2_PARAMS, &[])
    }
    pub fn sync_pump_fan(&self, pump_pwm: u16, fan1: u8, fan2: u8, fan3: u8) -> Vec<u8> {
        let mut payload = vec![0u8; 492];
        payload[0..4].copy_from_slice(&[0xFF, 0x0F, 0xA2, 0x00]);
        payload[4] = (pump_pwm >> 8) as u8;
        payload[5] = pump_pwm as u8;
        payload[6] = fan1;
        payload[7] = fan2;
        payload[8] = fan3;
        let crc = crc16_ccitt(&payload[..12]);
        payload[12] = (crc >> 8) as u8;
        payload[13] = crc as u8;
        self.build(CMD_SYNC_PUMP_FAN, &payload)
    }
    pub fn push_rgb_data(&self, payload_len: usize) -> Vec<u8> {
        let mut params = [0u8; 8];
        params[4..8].copy_from_slice(&(payload_len as u32).to_be_bytes());
        self.build(CMD_PUSH_RGB_DATA, &params)
    }
}

/// Decrypt a 512-byte header back to its 500-byte plaintext (for tests/diagnostics).
pub fn decrypt_header(header: &[u8]) -> Option<Vec<u8>> {
    DesCbcDec::new(DES_KEY.into(), DES_KEY.into()).decrypt_padded_vec_mut::<Pkcs7>(&header[..504]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16() {
        assert_eq!(crc16_ccitt(b"123456789"), 0x31C3);
        assert_eq!(crc16_ccitt(b""), 0);
    }

    #[test]
    fn header_layout() {
        let b = PacketBuilder::new();
        let h = b.jpeg(0x12345);
        assert_eq!(h.len(), 512);
        assert_eq!(&h[510..], &[0xA1, 0x1A]);
        assert_eq!(&h[504..510], &[0u8; 6]);
        let plain = decrypt_header(&h).unwrap();
        assert_eq!(plain.len(), 500);
        assert_eq!(plain[0], CMD_PUSH_JPG);
        assert_eq!(&plain[2..4], &[0x1A, 0x6D]);
        assert_eq!(&plain[8..12], &0x12345u32.to_be_bytes());
        let t1 = u32::from_le_bytes(plain[4..8].try_into().unwrap());
        let t2 = u32::from_le_bytes(decrypt_header(&b.get_ver()).unwrap()[4..8].try_into().unwrap());
        assert!(t2 > t1);
    }

    #[test]
    fn sync_pump_fan_crc() {
        let plain = decrypt_header(&PacketBuilder::new().sync_pump_fan(0x0123, 10, 20, 30)).unwrap();
        let p = &plain[8..];
        assert_eq!(&p[..9], &[0xFF, 0x0F, 0xA2, 0x00, 0x01, 0x23, 10, 20, 30]);
        let crc = crc16_ccitt(&p[..12]);
        assert_eq!(&p[12..14], &crc.to_be_bytes());
    }
}
