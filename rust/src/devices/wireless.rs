//! Lian Li wireless (L-Wireless) controller: TX + RX dongles and the fan groups
//! and AIOs bound to them. See the Python module for the protocol summary.

use crate::ids;
use crate::proto::tinyuz;
use crate::usbio::{find_all, sleep_ms, Transport, UsbBulk, UsbError, UsbResult};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const USB_CMD_SEND_RF: u8 = 0x10;
pub const USB_CMD_GET_MAC: u8 = 0x11;

pub const RF_SELECT: u8 = 0x12;
pub const RF_PWM: u8 = 0x10;
pub const RF_SET_RGB: u8 = 0x20;
pub const RF_AIO_PARAMS: u8 = 0x21;
pub const RF_MB_LIGHT_SYNC: u8 = 0x27;
/// The dongle's once-a-second broadcast (L-Connect's RF_ClockSync).
pub const RF_CLOCK_SYNC: u8 = 0x14;

pub const RF_DATA_SIZE: usize = 240;
pub const RF_CHUNK: usize = 60;
pub const RGB_CHUNK_BYTES: usize = 220;
pub const MAX_RGB_COMPRESSED: usize = 12_288;
pub const RECORD_SIZE: usize = 42;
pub const AIO_PARAM_LEN: usize = 32;

const GAP_BETWEEN_FRAMES: f64 = 0.005;
const GAP_AFTER_RGB: f64 = 0.010;

#[derive(Debug, Clone, Copy)]
pub struct FanKind {
    pub key: &'static str,
    pub name: &'static str,
    pub leds_per_fan: usize,
    pub min_duty_pct: u32,
    pub is_aio: bool,
    pub pump_rpm: Option<(u32, u32)>,
    pub fixed_leds: Option<usize>,
    pub cl_filter: bool,
    pub mb_sync: bool,
}

const fn fan(key: &'static str, name: &'static str, leds: usize, min: u32) -> FanKind {
    FanKind { key, name, leds_per_fan: leds, min_duty_pct: min, is_aio: false, pump_rpm: None, fixed_leds: None, cl_filter: false, mb_sync: true }
}

pub const KINDS: &[FanKind] = &[
    fan("slv3", "UNI FAN SL V3 Wireless", 40, 14),
    fan("slv3lcd", "UNI FAN SL V3 Wireless LCD", 40, 14),
    fan("tlv2", "UNI FAN TL Wireless", 26, 11),
    fan("tlv2lcd", "UNI FAN TL Wireless LCD", 26, 10),
    fan("slinf", "UNI FAN SL-INF Wireless", 44, 11),
    FanKind { cl_filter: true, ..fan("cl", "UNI FAN CL Wireless", 24, 10) },
    FanKind { cl_filter: true, ..fan("clv2", "UNI FAN CL V2 Wireless", 24, 10) },
    fan("slinfv3", "UNI FAN SL-INF V3 Wireless", 44, 10),
    fan("tlv3", "UNI FAN TL V3 Wireless", 26, 11),
    fan("slv4", "UNI FAN SL V4 Wireless", 52, 14),
    fan("p28v2", "UNI FAN P28 V2 Wireless", 9, 8),
    FanKind { is_aio: true, pump_rpm: Some((1600, 2500)), ..fan("h2c", "HydroShift II LCD-C (wireless)", 24, 10) },
    FanKind { is_aio: true, pump_rpm: Some((1600, 3200)), ..fan("h2s", "HydroShift II LCD-S (wireless)", 24, 10) },
    FanKind { fixed_leds: Some(0), mb_sync: false, ..fan("strimer", "Strimer Plus Wireless", 0, 0) },
    FanKind { fixed_leds: Some(88), mb_sync: false, ..fan("us88", "Universal Screen 8.8\" (wireless RGB)", 0, 0) },
    FanKind { mb_sync: false, ..fan("unknown", "Wireless device", 20, 10) },
];

pub fn kind(key: &str) -> &'static FanKind {
    KINDS.iter().find(|k| k.key == key).unwrap_or(&KINDS[KINDS.len() - 1])
}

fn strimer_leds(device_type: u8) -> usize {
    match device_type {
        1 => 116,
        2 => 132,
        3 => 174,
        4 => 88,
        _ => 0,
    }
}

pub fn kind_from_fan_byte(b: u8) -> &'static str {
    match b {
        20..=22 => "slv3",
        23..=26 => "slv3lcd",
        27 | 32..=35 => "tlv2lcd",
        28..=31 => "tlv2",
        36..=39 => "slinf",
        40..=42 => "cl",
        43..=50 => "slinfv3",
        51..=58 => "tlv3",
        59..=62 => "slv4",
        63 => "p28v2",
        126 | 127 => "clv2",
        _ => "unknown",
    }
}

pub fn mac_str(mac: &[u8]) -> String {
    mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let parts: Vec<u8> = text.split(':').map(|p| u8::from_str_radix(p, 16)).collect::<Result<_, _>>().ok()?;
    parts.try_into().ok()
}

#[derive(Debug, Clone)]
pub struct WirelessDevice {
    pub mac: [u8; 6],
    pub master_mac: [u8; 6],
    pub channel: u8,
    pub rx_type: u8,
    pub device_type: u8,
    pub fan_count: usize,
    pub right_attach: bool,
    pub fan_types: [u8; 4],
    pub fan_rpms: [u32; 4],
    pub current_pwm: [u8; 4],
    pub cmd_seq: u8,
    pub kind: &'static str,
    pub effect_index: [u8; 4],
    pub mb_sync: bool,
    pub coolant_temp: Option<u8>,
    pub last_seen: Instant,
    /// Fan count in the record, before any assumption or override.
    pub reported_fans: usize,
}

impl WirelessDevice {
    pub fn id(&self) -> String {
        mac_str(&self.mac)
    }
    pub fn info(&self) -> &'static FanKind {
        kind(self.kind)
    }
    pub fn is_aio(&self) -> bool {
        self.info().is_aio
    }
    pub fn pump_rpm(&self) -> Option<u32> {
        if self.is_aio() {
            Some(self.fan_rpms[3])
        } else {
            None
        }
    }

    /// LED counts per zone, in upload order (pump ring first on AIOs).
    pub fn zone_led_counts(&self) -> Vec<usize> {
        let info = self.info();
        if self.kind == "strimer" {
            return vec![strimer_leds(self.device_type)];
        }
        if let Some(n) = info.fixed_leds {
            return vec![n];
        }
        let mut zones = if info.is_aio { vec![24] } else { vec![] };
        zones.extend(std::iter::repeat(info.leds_per_fan).take(self.fan_count));
        zones
    }

    pub fn led_count(&self) -> usize {
        self.zone_led_counts().iter().sum()
    }

    /// CL fans and HydroShift II radiator fans: a hub and an outer ring per fan.
    pub fn cl_layout(&self) -> Option<crate::effects::ClLayout> {
        matches!(self.kind, "cl" | "clv2" | "h2s" | "h2c").then(|| crate::effects::ClLayout { pump: self.is_aio(), fans: self.fan_count })
    }

    /// An AIO that reports no fans has L-Connect's "MB RPM Sync" on: its fans then follow the
    /// motherboard header and ignore wireless speed commands. Only reported, not switched.
    pub fn rpm_sync_suspected(&self) -> bool {
        self.is_aio() && self.reported_fans == 0
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id(),
            "kind": self.kind,
            "name": self.info().name,
            "master": mac_str(&self.master_mac),
            "channel": self.channel,
            "rx": self.rx_type,
            "fan_count": self.fan_count,
            "fan_rpm": self.fan_rpms[..self.fan_count.min(4)].to_vec(),
            "pump_rpm": self.pump_rpm(),
            "pwm": self.current_pwm.to_vec(),
            "coolant_temp": self.coolant_temp,
            "mb_sync": self.mb_sync,
            "rpm_sync": self.rpm_sync_suspected(),
            "zones": self.zone_led_counts(),
            "parts": self.cl_layout().map(|l| l.parts()).unwrap_or_default(),
            "is_aio": self.is_aio(),
        })
    }
}

/// A wireless HydroShift II reports 0 fans while "MB RPM Sync" is on; assume the 360's three.
pub const AIO_ASSUMED_FANS: usize = 3;

pub fn parse_record(rec: &[u8]) -> Option<WirelessDevice> {
    if rec.len() < RECORD_SIZE || rec[41] != 0x1C {
        return None;
    }
    let device_type = rec[18];
    if device_type == 0xFF {
        return None;
    }
    let mac: [u8; 6] = rec[0..6].try_into().ok()?;
    if mac == [0; 6] {
        return None;
    }
    let raw_count = rec[19] as usize;
    let right = raw_count >= 10;
    let mut fan_count = 4.min(if right { raw_count - 10 } else { raw_count });
    let fan_types: [u8; 4] = rec[24..28].try_into().ok()?;
    let kind_key = match device_type {
        10 => "h2c",
        11 => "h2s",
        1..=9 => "strimer",
        88 => "us88",
        _ => {
            let first = fan_types.iter().copied().find(|&b| b != 0).unwrap_or(0);
            if first != 0 {
                kind_from_fan_byte(first)
            } else {
                "unknown"
            }
        }
    };
    let mut rpms = [0u32; 4];
    for (i, r) in rpms.iter_mut().enumerate() {
        *r = (((rec[28 + 2 * i] & 0x0F) as u32) << 8) | rec[29 + 2 * i] as u32;
    }
    let is_aio = kind(kind_key).is_aio;
    let reported = fan_count;
    if is_aio && fan_count == 0 {
        fan_count = AIO_ASSUMED_FANS;
    }
    Some(WirelessDevice {
        mac,
        master_mac: rec[6..12].try_into().ok()?,
        channel: rec[12],
        rx_type: rec[13],
        device_type,
        fan_count,
        right_attach: right,
        fan_types,
        fan_rpms: rpms,
        current_pwm: rec[36..40].try_into().ok()?,
        cmd_seq: rec[40],
        kind: kind_key,
        effect_index: rec[20..24].try_into().ok()?,
        mb_sync: rec[28] & 0x40 != 0,
        coolant_temp: if is_aio && rec[27] != 0 { Some(rec[27]) } else { None },
        last_seen: Instant::now(),
        reported_fans: reported,
    })
}

pub fn apply_pwm_constraints(dev: &WirelessDevice, pwm: &[i64]) -> [u8; 4] {
    let mut out = [0u8; 4];
    for (i, v) in pwm.iter().take(4).enumerate() {
        out[i] = (*v).clamp(0, 255) as u8;
    }
    let info = dev.info();
    let min_pwm = (info.min_duty_pct as f64 / 100.0 * 255.0) as u8;
    for i in 0..4 {
        let pump_slot = i == 3 && info.is_aio;
        if i >= dev.fan_count && !pump_slot {
            out[i] = 0;
            continue;
        }
        if out[i] > 0 && out[i] < min_pwm {
            out[i] = min_pwm;
        }
        if info.cl_filter {
            if out[i] == 153 || out[i] == 154 {
                out[i] = 152;
            } else if out[i] == 155 {
                out[i] = 156;
            }
        }
    }
    if dev.right_attach && dev.kind.starts_with("slinf") {
        let n = dev.fan_count.min(4);
        out[..n].reverse();
    }
    out
}

/// Pump speed is set as a timer value; piecewise-linear vendor tables.
pub fn pump_rpm_to_timer(rpm: i64, kind: &str) -> u16 {
    let t = if kind == "h2s" {
        let r = rpm.clamp(1600, 3200) as f64;
        if r <= 1800.0 {
            1590.0 - (r - 1600.0) * 0.95
        } else if r <= 2000.0 {
            1400.0 - (r - 1800.0)
        } else if r <= 2200.0 {
            1200.0 - (r - 2000.0)
        } else if r <= 2400.0 {
            1000.0 - (r - 2200.0)
        } else if r <= 2600.0 {
            800.0 - (r - 2400.0)
        } else if r <= 2800.0 {
            580.0 - (r - 2600.0) * 1.11
        } else if r <= 3000.0 {
            330.0 - (r - 2800.0) * 1.2
        } else {
            90.0 - (r - 3000.0) * 0.45
        }
    } else {
        let r = rpm.clamp(1600, 2500) as f64;
        if r <= 1720.0 {
            1500.0 - (r - 1600.0) * 1.667
        } else if r <= 1870.0 {
            1300.0 - (r - 1720.0) * 2.0
        } else if r <= 2000.0 {
            1000.0 - (r - 1870.0) * 1.23
        } else if r <= 2300.0 {
            840.0 - (r - 2000.0) * 2.0
        } else if r <= 2400.0 {
            240.0 - (r - 2300.0) * 1.8
        } else {
            60.0 - (r - 2400.0) * 0.5
        }
    };
    t.clamp(0.0, 65535.0) as u16
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AioInputs {
    pub cpu_temp: Option<f64>,
    pub cpu_load: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub gpu_load: Option<f64>,
}

pub fn build_aio_params(pump_rpm: i64, kind: &str, inputs: AioInputs, brightness: i64, theme: i64, rotation: u8) -> [u8; AIO_PARAM_LEN] {
    let mut p = [0u8; AIO_PARAM_LEN];
    let mut put = |idx_val: usize, idx_ok: usize, value: Option<f64>| {
        if let Some(v) = value {
            p[idx_val] = v.clamp(0.0, 99.0) as u8;
            p[idx_ok] = 1;
        }
    };
    put(0, 8, inputs.cpu_temp);
    put(1, 9, inputs.cpu_load);
    put(2, 10, inputs.gpu_temp);
    put(3, 11, inputs.gpu_load);
    p[6] = 5;
    p[7] = 1;
    for i in 13..25 {
        p[i] = 0xFF;
    }
    p[25] = brightness.clamp(0, 100) as u8;
    p[26] = 1;
    p[27] = theme.clamp(0, 12) as u8;
    let timer = pump_rpm_to_timer(pump_rpm, kind);
    p[28] = (timer >> 8) as u8;
    p[29] = (timer & 0xFF) as u8;
    p[30] = rotation & 3;
    p
}

pub type Rgb = (u8, u8, u8);

/// Build the RF_SET_RGB frame sequence for a looping animation.
/// `hundredths`: frame interval in hundredths of an RF tick (160 per millisecond).
pub fn rgb_upload_packets(target: &[u8; 6], master: &[u8; 6], frames: &[Vec<Rgb>], hundredths: i64) -> Result<Vec<[u8; RF_DATA_SIZE]>, String> {
    if frames.is_empty() {
        return Err("no frames".into());
    }
    let led_count = frames[0].len();
    if !(1..=255).contains(&led_count) || frames.iter().any(|f| f.len() != led_count) {
        return Err("frames must share one LED count between 1 and 255".into());
    }
    let mut raw = Vec::with_capacity(frames.len() * led_count * 3);
    for f in frames {
        for &(r, g, b) in f {
            raw.extend_from_slice(&[r, g, b]);
        }
    }
    let compressed = tinyuz::compress(&raw);
    if compressed.len() > MAX_RGB_COMPRESSED {
        return Err(format!("animation too large after compression ({} bytes); use fewer frames", compressed.len()));
    }
    let hundredths = hundredths.clamp(100, 6_553_599);
    let (ticks, frac) = ((hundredths / 100) as u16, (hundredths % 100) as u8);
    let frame_count = frames.len() as u16;
    let mut h: u32 = 0x811C9DC5;
    let mut feed = compressed.clone();
    feed.extend_from_slice(&ticks.to_be_bytes());
    feed.push(frac);
    feed.extend_from_slice(&frame_count.to_be_bytes());
    feed.push(led_count as u8);
    feed.extend_from_slice(&[0; 5]);
    for b in feed {
        h = (h ^ b as u32).wrapping_mul(0x01000193);
    }
    let mut effect = h.to_be_bytes();
    effect[0] |= 0x80;
    let total = compressed.len().div_ceil(RGB_CHUNK_BYTES) + 1;
    let mut packets = Vec::with_capacity(total);
    for index in 0..total {
        let mut pkt = [0u8; RF_DATA_SIZE];
        pkt[0] = RF_SELECT;
        pkt[1] = RF_SET_RGB;
        pkt[2..8].copy_from_slice(target);
        pkt[8..14].copy_from_slice(master);
        pkt[14..18].copy_from_slice(&effect);
        pkt[18] = index as u8;
        pkt[19] = total as u8;
        if index == 0 {
            pkt[20..24].copy_from_slice(&(compressed.len() as u32).to_be_bytes());
            pkt[25..27].copy_from_slice(&frame_count.to_be_bytes());
            pkt[27] = led_count as u8;
            pkt[32..34].copy_from_slice(&ticks.to_be_bytes());
            pkt[34] = frac;
        } else {
            let off = (index - 1) * RGB_CHUNK_BYTES;
            let data = &compressed[off..(off + RGB_CHUNK_BYTES).min(compressed.len())];
            pkt[20..20 + data.len()].copy_from_slice(data);
        }
        packets.push(pkt);
    }
    Ok(packets)
}

// ---------------------------------------------------------------------------
// Controller

struct State {
    master_mac: [u8; 6],
    channel: u8,
    devices: BTreeMap<String, WirelessDevice>,
    others: BTreeMap<String, WirelessDevice>,
    pages: usize,
    last_raw: Vec<Vec<u8>>,
    order: Vec<String>,
    seq: BTreeMap<String, u8>,
    error: Option<String>,
    uploaded_effects: BTreeMap<String, ([u8; 4], Instant)>,
}

type Listener = Box<dyn Fn() + Send + Sync>;

pub struct WirelessController {
    tx: Arc<dyn Transport>,
    rx: Arc<dyn Transport>,
    state: Mutex<State>,
    last_frame: Mutex<Option<([u8; 6], u8, Instant)>>,
    /// device id -> fan count, from config
    pub fan_overrides: Mutex<BTreeMap<String, usize>>,
    listeners: Mutex<Vec<Listener>>,
    stop: AtomicBool,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
pub const STALE_AFTER: Duration = Duration::from_secs(15);

impl WirelessController {
    pub fn present() -> bool {
        !find_all(ids::TX_IDS).is_empty() && !find_all(ids::RX_IDS).is_empty()
    }

    /// Open both dongles and find the master MAC.
    pub fn open() -> UsbResult<Arc<Self>> {
        let tx = find_all(ids::TX_IDS);
        let rx = find_all(ids::RX_IDS);
        if tx.is_empty() || rx.is_empty() {
            return Err(UsbError("wireless TX and RX dongles not both found".into()));
        }
        let txb = UsbBulk::new(&tx[0], "Wireless TX")?;
        let rxb = UsbBulk::new(&rx[0], "Wireless RX")?;
        let me = Arc::new(Self::with_transports(Arc::new(txb), Arc::new(rxb)));
        me.discover_master()?;
        Ok(me)
    }

    pub fn with_transports(tx: Arc<dyn Transport>, rx: Arc<dyn Transport>) -> Self {
        WirelessController {
            tx,
            rx,
            state: Mutex::new(State {
                master_mac: [0; 6],
                channel: 8,
                devices: BTreeMap::new(),
                others: BTreeMap::new(),
                pages: 1,
                last_raw: vec![],
                order: vec![],
                seq: BTreeMap::new(),
                error: None,
                uploaded_effects: BTreeMap::new(),
            }),
            last_frame: Mutex::new(None),
            fan_overrides: Mutex::new(BTreeMap::new()),
            listeners: Mutex::new(vec![]),
            stop: AtomicBool::new(false),
            thread: Mutex::new(None),
        }
    }

    pub fn master_mac(&self) -> [u8; 6] {
        self.state.lock().master_mac
    }
    pub fn channel(&self) -> u8 {
        self.state.lock().channel
    }
    pub fn error(&self) -> Option<String> {
        self.state.lock().error.clone()
    }
    pub fn last_raw(&self) -> Vec<Vec<u8>> {
        self.state.lock().last_raw.clone()
    }
    pub fn others(&self) -> Vec<WirelessDevice> {
        self.state.lock().others.values().cloned().collect()
    }
    pub fn uploaded_effect(&self, dev_id: &str) -> Option<([u8; 4], Instant)> {
        self.state.lock().uploaded_effects.get(dev_id).copied()
    }
    pub fn add_listener(&self, f: Listener) {
        self.listeners.lock().push(f);
    }

    pub fn start(self: &Arc<Self>) {
        self.stop.store(false, Ordering::SeqCst);
        let me = Arc::clone(self);
        let h = std::thread::Builder::new().name("wireless-poll".into()).spawn(move || me.poll_loop()).expect("spawn");
        *self.thread.lock() = Some(h);
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.lock().take() {
            let _ = h.join();
        }
        self.tx.close();
        self.rx.close();
    }

    pub fn discover_master(&self) -> UsbResult<()> {
        let mut channels: Vec<u8> = vec![8, 8, 8];
        channels.extend((2..39).step_by(2).filter(|&c| c != 8));
        channels.extend((1..40).step_by(2));
        for ch in channels {
            let resp = {
                let _g = self.tx.lock();
                self.tx.flush();
                let mut cmd = vec![USB_CMD_GET_MAC, ch];
                cmd.resize(64, 0);
                self.tx.write(&cmd, 1000)?;
                self.tx.read(64, 500)?
            };
            match &resp {
                Some(r) => log::debug!("GET_MAC ch {ch}: {} bytes {}", r.len(), r.iter().take(16).map(|b| format!("{b:02x}")).collect::<String>()),
                None => log::debug!("GET_MAC ch {ch}: no reply"),
            }
            if let Some(r) = resp {
                if r.len() >= 13 && r[0] == USB_CMD_GET_MAC && r[1..7].iter().any(|&b| b != 0) && u32::from_be_bytes([r[7], r[8], r[9], r[10]]) > 1 {
                    let mut st = self.state.lock();
                    st.master_mac.copy_from_slice(&r[1..7]);
                    st.channel = ch;
                    log::info!("Wireless master {} on channel {}", mac_str(&st.master_mac), ch);
                    return Ok(());
                }
            }
        }
        Err(UsbError("wireless TX did not answer on any channel".into()))
    }

    pub fn poll(&self) -> UsbResult<()> {
        let pages = self.state.lock().pages.clamp(1, 26);
        let mut cmd = vec![USB_CMD_SEND_RF, pages as u8];
        cmd.resize(64, 0);
        let resp = {
            let _g = self.rx.lock();
            self.rx.flush();
            self.rx.write(&cmd, 1000)?;
            self.rx.read_until_silence(pages * 512, 100, 10)?
        };
        if resp.len() < 4 || resp[0] != USB_CMD_SEND_RF {
            return Err(UsbError("invalid GetDev reply".into()));
        }
        let count = (resp[1] as usize).min(pages * 10);
        let new_pages = (resp[1] as usize).div_ceil(10).max(1);
        let mut raw = vec![];
        for i in 0..count {
            let a = (4 + i * RECORD_SIZE).min(resp.len());
            let b = (4 + (i + 1) * RECORD_SIZE).min(resp.len());
            raw.push(resp[a..b].to_vec());
        }
        let now = Instant::now();
        let overrides = self.fan_overrides.lock().clone();
        let mut st = self.state.lock();
        st.pages = new_pages;
        st.last_raw = raw;
        let master = st.master_mac;
        let mut order = vec![];
        let mut ours = vec![];
        let mut theirs = vec![];
        let mut off = 4;
        for _ in 0..count {
            if off + RECORD_SIZE > resp.len() {
                break;
            }
            let rec = &resp[off..off + RECORD_SIZE];
            off += RECORD_SIZE;
            let Some(mut dev) = parse_record(rec) else { continue };
            dev.last_seen = now;
            if let Some(&n) = overrides.get(&dev.id()) {
                dev.fan_count = n.min(4);
            }
            if dev.master_mac == master {
                order.push(dev.id());
                ours.push(dev);
            } else {
                theirs.push(dev);
            }
        }
        if !order.is_empty() {
            st.order = order;
        }
        for d in theirs {
            st.others.insert(d.id(), d);
        }
        for d in ours {
            st.others.remove(&d.id());
            st.devices.insert(d.id(), d);
        }
        st.devices.retain(|_, d| now.duration_since(d.last_seen) <= STALE_AFTER);
        st.others.retain(|_, d| now.duration_since(d.last_seen) <= STALE_AFTER);
        Ok(())
    }

    fn poll_loop(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            match self.poll() {
                Ok(()) => self.state.lock().error = None,
                Err(e) => {
                    log::warn!("Wireless poll failed: {e}");
                    self.state.lock().error = Some(e.to_string());
                    for h in [&self.rx, &self.tx] {
                        if let Err(e) = h.reopen() {
                            log::debug!("reopen failed: {e}");
                        }
                    }
                }
            }
            for cb in self.listeners.lock().iter() {
                cb();
            }
            let deadline = Instant::now() + POLL_INTERVAL;
            while Instant::now() < deadline && !self.stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Our devices, sorted by id.
    pub fn snapshot(&self) -> Vec<WirelessDevice> {
        self.state.lock().devices.values().cloned().collect()
    }

    pub fn get(&self, dev_id: &str) -> Option<WirelessDevice> {
        self.state.lock().devices.get(dev_id).cloned()
    }

    fn send_frame(&self, dev: &WirelessDevice, rf: &[u8; RF_DATA_SIZE]) -> UsbResult<()> {
        let fallback = self.channel();
        let channel = if (1..=39).contains(&dev.channel) { dev.channel } else { fallback };
        let _g = self.tx.lock();
        let target: [u8; 6] = rf[2..8].try_into().unwrap();
        let opcode = rf[1];
        if let Some((lt, lop, at)) = *self.last_frame.lock() {
            if lt != target || lop != opcode {
                let gap = if lop == RF_SET_RGB { GAP_AFTER_RGB } else { GAP_BETWEEN_FRAMES };
                let wait = gap - at.elapsed().as_secs_f64();
                if wait > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(wait));
                }
            }
        }
        for idx in 0..RF_DATA_SIZE / RF_CHUNK {
            let mut pkt = Vec::with_capacity(64);
            pkt.extend_from_slice(&[USB_CMD_SEND_RF, idx as u8, channel, dev.rx_type]);
            pkt.extend_from_slice(&rf[idx * RF_CHUNK..(idx + 1) * RF_CHUNK]);
            if self.tx.write(&pkt, 1000)? != 64 {
                return Err(UsbError("short RF write".into()));
            }
            sleep_ms(1);
        }
        *self.last_frame.lock() = Some((target, opcode, Instant::now()));
        Ok(())
    }

    fn header(&self, dev: &WirelessDevice, opcode: u8) -> [u8; RF_DATA_SIZE] {
        let st = self.state.lock();
        let mut rf = [0u8; RF_DATA_SIZE];
        rf[0] = RF_SELECT;
        rf[1] = opcode;
        rf[2..8].copy_from_slice(&dev.mac);
        rf[8..14].copy_from_slice(&st.master_mac);
        rf[14] = dev.rx_type;
        rf[15] = st.channel;
        rf
    }

    /// 1-based position among our devices (the vendor's sensor-group index).
    fn slot_index(&self, dev: &WirelessDevice) -> u8 {
        let st = self.state.lock();
        let id = dev.id();
        match st.order.iter().position(|x| *x == id) {
            Some(i) => (i + 1) as u8,
            None => (st.order.len() + 1) as u8,
        }
    }

    fn next_seq(&self, dev: &WirelessDevice) -> u8 {
        let mut st = self.state.lock();
        let prev = *st.seq.get(&dev.id()).unwrap_or(&dev.cmd_seq);
        let nxt = if prev <= 253 { prev + 1 } else { 1 };
        st.seq.insert(dev.id(), nxt);
        nxt
    }

    fn require(&self, dev_id: &str) -> Result<WirelessDevice, String> {
        self.get(dev_id).ok_or_else(|| format!("wireless device {dev_id} not found (is it bound to this dongle?)"))
    }

    /// Set per-slot duty 0-255 (slot 3 is the pump on AIOs). Resend at least every second.
    /// True for a second after an RGB upload, while the device unpacks it; other
    /// frames sent to it then can make it drop the new effect.
    fn settling(&self, dev_id: &str) -> bool {
        self.state.lock().uploaded_effects.get(dev_id).map(|(_, at)| at.elapsed() < Duration::from_millis(1200)).unwrap_or(false)
    }

    pub fn set_fan_pwm(&self, dev_id: &str, pwm: &[i64]) -> anyhow::Result<[u8; 4]> {
        let dev = self.require(dev_id).map_err(anyhow::Error::msg)?;
        let values = apply_pwm_constraints(&dev, pwm);
        if self.settling(dev_id) {
            return Ok(values); // the next cooling pass sends it
        }
        let mut rf = self.header(&dev, RF_PWM);
        rf[16] = self.slot_index(&dev);
        rf[17..21].copy_from_slice(&values);
        self.send_frame(&dev, &rf)?;
        Ok(values)
    }

    pub fn set_aio_params(&self, dev_id: &str, params: &[u8; AIO_PARAM_LEN]) -> anyhow::Result<()> {
        let dev = self.require(dev_id).map_err(anyhow::Error::msg)?;
        if self.settling(dev_id) {
            return Ok(());
        }
        let mut rf = self.header(&dev, RF_AIO_PARAMS);
        rf[16] = self.slot_index(&dev);
        rf[18..18 + AIO_PARAM_LEN].copy_from_slice(params);
        self.send_frame(&dev, &rf)?;
        Ok(())
    }

    /// Broadcast the master clock frame that L-Connect sends every second. Without it the
    /// fans' firmware drops into a fallback of its own now and then (sgtaziz/lian-li-linux,
    /// clock_sync.rs). Bytes 14-63 carry the vendor's 0x14 filler: fans that read a
    /// receiver slot or channel from there must not get real values.
    /// Not used for now: on Alpha's PC fan groups lost their effect after these
    /// queries. The dongle's RGB playback clock (ticks of 0.625 ms) and when it was read. The
    /// devices pick each frame of an uploaded effect from this clock, so LConnect can
    /// show a streamed device's frames in step with them. The GET_MAC reply carries it
    /// after the master address (as in sgtaziz/lian-li-linux's read_rgb_clock).
    #[allow(dead_code)]
    pub fn read_rgb_clock(&self) -> UsbResult<Option<(u32, Instant)>> {
        let (master, channel) = {
            let st = self.state.lock();
            (st.master_mac, st.channel)
        };
        if master == [0; 6] || !(1..=39).contains(&channel) {
            return Ok(None);
        }
        let _g = self.tx.lock();
        self.tx.flush();
        let mut cmd = vec![USB_CMD_GET_MAC, channel];
        cmd.resize(64, 0);
        self.tx.write(&cmd, 1000)?;
        let r = self.tx.read(64, 500)?;
        let at = Instant::now();
        Ok(r.filter(|r| r.len() >= 11 && r[0] == USB_CMD_GET_MAC && r[1..7] == master).map(|r| (u32::from_be_bytes([r[7], r[8], r[9], r[10]]), at)))
    }

    pub fn send_clock_sync(&self) -> UsbResult<()> {
        let (master, channel) = {
            let st = self.state.lock();
            (st.master_mac, st.channel)
        };
        if master == [0; 6] || !(1..=39).contains(&channel) {
            return Ok(());
        }
        let mut rf = [0u8; RF_DATA_SIZE];
        rf[0] = RF_SELECT;
        rf[1] = RF_CLOCK_SYNC;
        rf[8..14].copy_from_slice(&master);
        rf[14..64].fill(0x14);
        let _g = self.tx.lock();
        if let Some((_, lop, at)) = *self.last_frame.lock() {
            let gap = if lop == RF_SET_RGB { GAP_AFTER_RGB } else { GAP_BETWEEN_FRAMES };
            let wait = gap - at.elapsed().as_secs_f64();
            if wait > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(wait));
            }
        }
        for idx in 0..RF_DATA_SIZE / RF_CHUNK {
            let mut pkt = Vec::with_capacity(64);
            pkt.extend_from_slice(&[USB_CMD_SEND_RF, idx as u8, channel, 0xFF]);
            pkt.extend_from_slice(&rf[idx * RF_CHUNK..(idx + 1) * RF_CHUNK]);
            if self.tx.write(&pkt, 1000)? != 64 {
                return Err(UsbError("short RF write".into()));
            }
            sleep_ms(1);
        }
        *self.last_frame.lock() = Some(([0; 6], RF_CLOCK_SYNC, Instant::now()));
        Ok(())
    }

    pub fn set_mb_sync(&self, dev_id: &str, enabled: bool) -> anyhow::Result<()> {
        let dev = self.require(dev_id).map_err(anyhow::Error::msg)?;
        let mut rf = self.header(&dev, RF_MB_LIGHT_SYNC);
        rf[16] = self.slot_index(&dev).wrapping_sub(1);
        rf[17] = self.next_seq(&dev);
        rf[20] = enabled as u8;
        self.send_frame(&dev, &rf)?;
        Ok(())
    }

    /// Upload a looping RGB animation that the fans then play on their own.
    /// `hundredths`: frame interval in hundredths of an RF tick (160 per millisecond).
    pub fn upload_rgb(&self, dev_id: &str, frames: &[Vec<Rgb>], hundredths: i64) -> anyhow::Result<()> {
        let dev = self.require(dev_id).map_err(anyhow::Error::msg)?;
        let leds = dev.led_count();
        if leds > 0 && frames.first().map(|f| f.len()) != Some(leds) {
            anyhow::bail!("{} expects {} LEDs per frame, got {}", dev.info().name, leds, frames.first().map(|f| f.len()).unwrap_or(0));
        }
        if dev.mb_sync && dev.info().mb_sync {
            // While "motherboard RGB sync" is on, the fans copy the board's ARGB signal and
            // ignore uploads. The off command gets lost now and then, so repeat it (as
            // L-Connect does) until the device reports sync off.
            let deadline = Instant::now() + Duration::from_secs(4);
            let mut sends = 0;
            loop {
                if sends < 10 {
                    self.set_mb_sync(dev_id, false)?;
                    sends += 1;
                }
                sleep_ms(400);
                if self.get(dev_id).map(|cur| !cur.mb_sync).unwrap_or(false) {
                    break;
                }
                if Instant::now() >= deadline {
                    log::warn!("{dev_id} still has motherboard RGB sync on after {sends} tries; its fans may ignore LConnect's colours");
                    break;
                }
            }
        }
        let packets = rgb_upload_packets(&dev.mac, &self.master_mac(), frames, hundredths).map_err(anyhow::Error::msg)?;
        // Give the previous device's upload time to land before the next one starts:
        // back-to-back uploads (Device order sends one to every group at once) were
        // being missed by some groups.
        if let Some((last, op, at)) = *self.last_frame.lock() {
            if op == RF_SET_RGB && last != dev.mac {
                let wait = Duration::from_millis(250).saturating_sub(at.elapsed());
                std::thread::sleep(wait);
            }
        }
        // Keep the whole upload together: a fan-speed frame from the cooling loop
        // landing between its packets can make the device drop the upload.
        let _whole = self.tx.lock();
        for (index, pkt) in packets.iter().enumerate() {
            let repeats = if index == 0 { 4 } else { 1 };
            for r in 0..repeats {
                self.send_frame(&dev, pkt)?;
                if r + 1 < repeats {
                    sleep_ms(20);
                }
            }
        }
        let effect: [u8; 4] = packets[0][14..18].try_into().unwrap();
        self.state.lock().uploaded_effects.insert(dev_id.to_string(), (effect, Instant::now()));
        log::info!("Uploaded {}-frame RGB loop to {} ({} packets)", frames.len(), dev.id(), packets.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::{ReentrantMutex, ReentrantMutexGuard};

    #[allow(clippy::too_many_arguments)]
    fn record_with(mac: [u8; 6], master: [u8; 6], dtype: u8, fans: usize, ftype: u8, rpm: [u32; 4]) -> Vec<u8> {
        let mut r = vec![0u8; 42];
        r[0..6].copy_from_slice(&mac);
        r[6..12].copy_from_slice(&master);
        r[12] = 8;
        r[13] = 2;
        r[18] = dtype;
        r[19] = fans as u8;
        for i in 0..fans.min(4) {
            r[24 + i] = ftype;
        }
        for (i, v) in rpm.iter().enumerate() {
            r[28 + 2 * i] = ((v >> 8) & 0x0F) as u8;
            r[29 + 2 * i] = (v & 0xFF) as u8;
        }
        r[40] = 5;
        r[41] = 0x1C;
        r
    }
    fn record() -> Vec<u8> {
        record_with([1, 2, 3, 4, 5, 6], [9; 6], 0, 3, 40, [1000, 1100, 1200, 0])
    }

    #[test]
    fn parse_cl_record() {
        let d = parse_record(&record()).unwrap();
        assert_eq!(d.kind, "cl");
        assert_eq!(d.fan_count, 3);
        assert_eq!(&d.fan_rpms[..3], &[1000, 1100, 1200]);
        assert_eq!(d.zone_led_counts(), vec![24, 24, 24]);
        assert!(parse_record(&record()[..41]).is_none());
        let mut bad = record();
        bad[41] = 0;
        assert!(parse_record(&bad).is_none());
        let mut m = record();
        m[18] = 0xFF;
        assert!(parse_record(&m).is_none());
    }

    #[test]
    fn parse_hydroshift_wireless() {
        let mut rec = record_with([1, 2, 3, 4, 5, 6], [9; 6], 10, 3, 40, [1000, 1100, 1200, 0]);
        rec[27] = 31;
        let d = parse_record(&rec).unwrap();
        assert_eq!(d.kind, "h2c");
        assert!(d.is_aio());
        assert_eq!(d.coolant_temp, Some(31));
        assert_eq!(d.zone_led_counts(), vec![24, 24, 24, 24]);
    }

    #[test]
    fn hydroshift_with_no_fans_assumes_three() {
        let d = parse_record(&record_with([1, 2, 3, 4, 5, 6], [9; 6], 11, 0, 0, [0; 4])).unwrap();
        assert_eq!(d.fan_count, 3);
        assert!(d.rpm_sync_suspected());
    }

    #[test]
    fn pwm_constraints_match_reference_vectors() {
        let d = parse_record(&record()).unwrap();
        assert_eq!(apply_pwm_constraints(&d, &[153, 154, 155, 255]), [152, 152, 156, 0]);
        assert_eq!(apply_pwm_constraints(&d, &[0, 1, 255, 255]), [0, 25, 255, 0]);
    }

    #[test]
    fn rgb_packets() {
        let frames = vec![vec![(255, 0, 0); 72], vec![(0, 255, 0); 72]];
        let pk = rgb_upload_packets(&[1; 6], &[9; 6], &frames, 100 * 160).unwrap();
        let head = pk[0];
        assert_eq!(&head[..2], &[0x12, 0x20]);
        assert_eq!(head[18], 0);
        assert_eq!(head[19] as usize, pk.len());
        let clen = u32::from_be_bytes(head[20..24].try_into().unwrap()) as usize;
        assert_eq!(u16::from_be_bytes([head[25], head[26]]), 2);
        assert_eq!(head[27], 72);
        assert_eq!(u16::from_be_bytes([head[32], head[33]]), 160);
        assert!(head[14] & 0x80 != 0);
        let data: Vec<u8> = pk[1..].iter().flat_map(|p| p[20..240].to_vec()).take(clen).collect();
        let mut want = vec![];
        for _ in 0..72 {
            want.extend_from_slice(&[255, 0, 0]);
        }
        for _ in 0..72 {
            want.extend_from_slice(&[0, 255, 0]);
        }
        assert_eq!(tinyuz::decompress(&data).unwrap(), want);
    }

    #[test]
    fn pump_timer_tables() {
        assert_eq!(pump_rpm_to_timer(1600, "h2c"), 1500);
        assert_eq!(pump_rpm_to_timer(2500, "h2c"), 10);
        assert_eq!(pump_rpm_to_timer(3200, "h2s"), 0);
        let p = build_aio_params(2000, "h2c", AioInputs { cpu_temp: Some(50.0), ..Default::default() }, 100, 0, 0);
        assert_eq!(p[0], 50);
        assert_eq!(p[8], 1);
        assert_eq!(u16::from_be_bytes([p[28], p[29]]), 840);
    }

    struct Fake {
        role: &'static str,
        records: Vec<Vec<u8>>,
        lock: ReentrantMutex<()>,
        pending: Mutex<Vec<Vec<u8>>>,
        sent: Mutex<Vec<Vec<u8>>>,
    }
    impl Fake {
        fn new(role: &'static str, records: Vec<Vec<u8>>) -> Self {
            Fake { role, records, lock: ReentrantMutex::new(()), pending: Mutex::new(vec![]), sent: Mutex::new(vec![]) }
        }
    }
    impl Transport for Fake {
        fn lock(&self) -> ReentrantMutexGuard<'_, ()> {
            self.lock.lock()
        }
        fn write(&self, data: &[u8], _t: u64) -> UsbResult<usize> {
            self.sent.lock().push(data.to_vec());
            if self.role == "tx" && data[0] == 0x11 && data[1] == 8 {
                let mut r = vec![0x11];
                r.extend_from_slice(&[9; 6]);
                r.extend_from_slice(&1000u32.to_be_bytes());
                r.resize(64, 0);
                self.pending.lock().push(r);
            } else if self.role == "rx" && data[0] == 0x10 {
                let mut body = vec![0x10, self.records.len() as u8, 0, 0];
                for r in &self.records {
                    body.extend_from_slice(r);
                }
                self.pending.lock().push(body);
            }
            Ok(data.len())
        }
        fn read(&self, _s: usize, _t: u64) -> UsbResult<Option<Vec<u8>>> {
            let mut p = self.pending.lock();
            Ok(if p.is_empty() { None } else { Some(p.remove(0)) })
        }
        fn flush(&self) {
            self.pending.lock().clear();
        }
        fn read_until_silence(&self, _m: usize, _a: u64, _b: u64) -> UsbResult<Vec<u8>> {
            Ok(self.read(0, 0)?.unwrap_or_default())
        }
        fn reopen(&self) -> UsbResult<()> {
            Ok(())
        }
        fn close(&self) {}
    }

    #[test]
    fn controller_flow() {
        let tx = Arc::new(Fake::new("tx", vec![]));
        let rx = Arc::new(Fake::new("rx", vec![record(), record_with([7; 6], [3; 6], 0, 3, 40, [1000, 1100, 1200, 0])]));
        let c = WirelessController::with_transports(tx.clone(), rx);
        c.discover_master().unwrap();
        assert_eq!(c.master_mac(), [9; 6]);
        assert_eq!(c.channel(), 8);
        c.poll().unwrap();
        assert_eq!(c.snapshot().iter().map(|d| d.id()).collect::<Vec<_>>(), vec!["01:02:03:04:05:06"]);
        assert_eq!(c.others().len(), 1);
        tx.sent.lock().clear();
        let vals = c.set_fan_pwm("01:02:03:04:05:06", &[128, 128, 128, 128]).unwrap();
        assert_eq!(vals, [128, 128, 128, 0]);
        let chunks = tx.sent.lock().clone();
        assert_eq!(chunks.len(), 4);
        assert!(chunks.iter().all(|x| x.len() == 64));
        assert_eq!(chunks.iter().map(|x| x[1]).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
        assert_eq!((chunks[0][2], chunks[0][3]), (8, 2));
        let rf: Vec<u8> = chunks.iter().flat_map(|x| x[4..].to_vec()).collect();
        let mut want = vec![0x12, 0x10, 1, 2, 3, 4, 5, 6];
        want.extend_from_slice(&[9; 6]);
        want.extend_from_slice(&[2, 8, 1, 128, 128, 128, 0]);
        assert_eq!(&rf[..21], &want[..]);
    }
}
