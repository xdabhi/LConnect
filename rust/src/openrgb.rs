//! OpenRGB SDK client for non-Lian Li RGB hardware (RAM, motherboard, GPU...).
//! Requires OpenRGB running with its SDK server enabled (`openrgb --server`; on NixOS
//! `services.hardware.openrgb.enable = true`).
//!
//! This is a small client for the SDK's binary protocol: it lists controllers,
//! switches one to its direct/custom mode and sends LED colours.

use crate::devices::wireless::Rgb;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"ORGB";
const REQUEST_CONTROLLER_COUNT: u32 = 0;
const REQUEST_CONTROLLER_DATA: u32 = 1;
const REQUEST_PROTOCOL_VERSION: u32 = 40;
const SET_CLIENT_NAME: u32 = 50;
const DEVICE_LIST_UPDATED: u32 = 100;
const RESIZE_ZONE: u32 = 1000;
const UPDATE_LEDS: u32 = 1050;
const SET_CUSTOM_MODE: u32 = 1100;
/// Highest protocol version this client understands.
const CLIENT_PROTOCOL: u32 = 4;

pub const DEVICE_TYPES: &[&str] = &[
    "motherboard", "dram", "gpu", "cooler", "ledstrip", "keyboard", "mouse", "mousemat", "headset", "headset_stand", "gamepad", "light", "speaker", "virtual",
    "storage", "case", "microphone", "accessory", "keypad", "unknown",
];

pub fn device_id(name: &str) -> String {
    format!("openrgb:{name}")
}

/// One label per device, numbering devices that share a name ("<name> #2", "#3"...).
pub fn unique_labels(names: &[String]) -> Vec<String> {
    let mut seen: std::collections::HashMap<&str, usize> = Default::default();
    names
        .iter()
        .map(|n| {
            let c = seen.entry(n.as_str()).or_insert(0);
            *c += 1;
            if *c == 1 {
                n.clone()
            } else {
                format!("{n} #{c}")
            }
        })
        .collect()
}

/// OpenRGB device names for hardware LConnect drives itself.
const LCONNECT_OWNED: &[&str] = &["lian li universal screen"];

fn type_alias(kind: &str) -> &str {
    match kind {
        "ram" | "memory" => "dram",
        "mainboard" | "mb" => "motherboard",
        k => k,
    }
}

pub fn is_lconnect_owned(name: &str) -> bool {
    let low = name.to_lowercase();
    LCONNECT_OWNED.iter().any(|p| low.starts_with(p))
}

/// True if one selector (`type:<kind>`, `openrgb:<name>` or the exact name) picks this device.
pub fn selector_matches(selector: &str, dev: &Value) -> bool {
    let sel = selector.trim().to_lowercase();
    if sel.is_empty() {
        return false;
    }
    if let Some(kind) = sel.strip_prefix("type:") {
        let t = dev.get("type_name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).or_else(|| dev.get("type").and_then(|v| v.as_str())).unwrap_or("");
        return t == type_alias(kind.trim());
    }
    let id = dev.get("id").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    let name = dev.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    sel == id || sel == name
}

pub fn is_selected(dev: &Value, selectors: &[String]) -> bool {
    if is_lconnect_owned(dev.get("name").and_then(|v| v.as_str()).unwrap_or("")) {
        return false;
    }
    selectors.iter().any(|s| selector_matches(s, dev))
}

/// One zone of a controller. Motherboard ARGB headers are "resizable": OpenRGB
/// can't tell how many LEDs hang off them, so they start at 0 until someone sets
/// the count (min..=max).
#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub name: String,
    pub leds: usize,
    pub min: usize,
    pub max: usize,
}

impl Zone {
    pub fn resizable(&self) -> bool {
        self.max > self.min
    }
}

#[derive(Debug, Clone)]
pub struct Controller {
    pub index: u32,
    pub name: String,
    pub type_name: String,
    pub leds: usize,
    pub zones: Vec<usize>,
    pub zone_info: Vec<Zone>,
    pub modes: Vec<String>,
}

/// The key a zone's own effect sits under in a lighting spec's "regions".
pub fn zone_part(index: usize) -> String {
    format!("zone:{index}")
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.p + n > self.b.len() {
            return Err("truncated controller data".into());
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        let raw = self.take(n)?;
        let raw = raw.split(|&b| b == 0).next().unwrap_or(&[]);
        Ok(String::from_utf8_lossy(raw).into_owned())
    }
}

pub fn parse_controller(index: u32, data: &[u8], version: u32) -> Result<Controller, String> {
    let mut r = Reader { b: data, p: 0 };
    r.u32()?; // data size
    let dtype = r.u32()? as usize;
    let name = r.string()?;
    if version >= 1 {
        r.string()?; // vendor
    }
    for _ in 0..4 {
        r.string()?; // description, version, serial, location
    }
    let num_modes = r.u16()?;
    r.u32()?; // active mode
    let mut modes = vec![];
    for _ in 0..num_modes {
        modes.push(r.string()?);
        r.take(4 + 4 + 8)?; // value, flags, speed min/max
        if version >= 3 {
            r.take(8)?; // brightness min/max
        }
        r.take(8 + 4)?; // colors min/max, speed
        if version >= 3 {
            r.take(4)?; // brightness
        }
        r.take(8)?; // direction, color mode
        let n = r.u16()? as usize;
        r.take(4 * n)?;
    }
    let num_zones = r.u16()?;
    let mut zones = vec![];
    let mut zone_info = vec![];
    for _ in 0..num_zones {
        let zname = r.string()?;
        r.u32()?; // type
        let min = r.u32()? as usize;
        let max = r.u32()? as usize;
        let leds = r.u32()? as usize;
        zones.push(leds);
        zone_info.push(Zone { name: zname, leds, min, max });
        let matrix_len = r.u16()? as usize;
        if matrix_len > 0 {
            r.take(matrix_len)?;
        }
        if version >= 4 {
            let segs = r.u16()?;
            for _ in 0..segs {
                r.string()?;
                r.take(12)?;
            }
        }
    }
    let num_leds = r.u16()? as usize;
    Ok(Controller {
        index,
        name,
        type_name: DEVICE_TYPES.get(dtype).copied().unwrap_or("unknown").to_string(),
        leds: num_leds,
        zones,
        zone_info,
        modes,
    })
}

struct Conn {
    stream: TcpStream,
    version: u32,
    controllers: Vec<Controller>,
    direct: std::collections::HashSet<String>,
    /// last colours sent per device, and when
    sent: std::collections::HashMap<String, (Vec<Rgb>, Instant)>,
}

impl Conn {
    fn send(&mut self, dev: u32, id: u32, payload: &[u8]) -> std::io::Result<()> {
        let mut pkt = Vec::with_capacity(16 + payload.len());
        pkt.extend_from_slice(MAGIC);
        pkt.extend_from_slice(&dev.to_le_bytes());
        pkt.extend_from_slice(&id.to_le_bytes());
        pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        pkt.extend_from_slice(payload);
        self.stream.write_all(&pkt)
    }

    fn recv_packet(&mut self) -> std::io::Result<(u32, u32, Vec<u8>)> {
        let mut head = [0u8; 16];
        self.stream.read_exact(&mut head)?;
        if &head[..4] != MAGIC {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad OpenRGB packet"));
        }
        let dev = u32::from_le_bytes(head[4..8].try_into().unwrap());
        let id = u32::from_le_bytes(head[8..12].try_into().unwrap());
        let size = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
        let mut body = vec![0u8; size];
        self.stream.read_exact(&mut body)?;
        Ok((dev, id, body))
    }

    /// Read until the reply to `id` arrives, skipping notifications.
    fn recv(&mut self, id: u32) -> std::io::Result<Vec<u8>> {
        loop {
            let (_, got, body) = self.recv_packet()?;
            if got == id {
                return Ok(body);
            }
        }
    }

    fn load_controllers(&mut self) -> std::io::Result<()> {
        self.send(0, REQUEST_CONTROLLER_COUNT, &[])?;
        let body = self.recv(REQUEST_CONTROLLER_COUNT)?;
        let count = body.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
        let mut out = vec![];
        for i in 0..count {
            let payload = if self.version > 0 { self.version.to_le_bytes().to_vec() } else { vec![] };
            self.send(i, REQUEST_CONTROLLER_DATA, &payload)?;
            let data = self.recv(REQUEST_CONTROLLER_DATA)?;
            match parse_controller(i, &data, self.version) {
                Ok(c) => out.push(c),
                Err(e) => log::warn!("OpenRGB controller {i}: {e}"),
            }
        }
        self.controllers = out;
        self.direct.clear();
        self.sent.clear();
        Ok(())
    }

    /// Pick up a device-list change the server announced since the last request.
    fn drain_notifications(&mut self) -> std::io::Result<()> {
        self.stream.set_nonblocking(true)?;
        let mut peek = [0u8; 16];
        let mut changed = false;
        loop {
            match self.stream.peek(&mut peek) {
                Ok(n) if n >= 16 => {
                    self.stream.set_nonblocking(false)?;
                    let (_, id, _) = self.recv_packet()?;
                    changed |= id == DEVICE_LIST_UPDATED;
                    self.stream.set_nonblocking(true)?;
                }
                Ok(0) => {
                    self.stream.set_nonblocking(false)?;
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "server closed the connection"));
                }
                _ => break,
            }
        }
        self.stream.set_nonblocking(false)?;
        if changed {
            self.load_controllers()?;
        }
        Ok(())
    }

    fn labels(&self) -> Vec<String> {
        unique_labels(&self.controllers.iter().map(|c| c.name.clone()).collect::<Vec<_>>())
    }
}

pub struct OpenRgbBridge {
    pub host: String,
    pub port: u16,
    conn: Mutex<Option<Conn>>,
    last_try: Mutex<Option<Instant>>,
    error: Mutex<Option<String>>,
}

const RETRY: Duration = Duration::from_secs(10);
/// Send the same colours again at most this often (it re-asserts them if something
/// else changed the device; a reconnect always sends them again).
const RESEND_SAME: Duration = Duration::from_secs(30);
/// Fastest an animated effect is sent to one OpenRGB device. On Windows the RAM sits
/// behind a slow SMBus driver, and a flood of updates makes OpenRGB fall behind.
const MIN_FRAME: Duration = Duration::from_millis(if cfg!(windows) { 100 } else { 0 });

impl OpenRgbBridge {
    pub fn new(host: &str, port: u16) -> Self {
        OpenRgbBridge { host: host.to_string(), port, conn: Mutex::new(None), last_try: Mutex::new(None), error: Mutex::new(None) }
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().clone()
    }

    pub fn connected(&self) -> bool {
        self.conn.lock().is_some()
    }

    fn open(&self) -> std::io::Result<Conn> {
        use std::net::ToSocketAddrs;
        let addr = (self.host.as_str(), self.port).to_socket_addrs()?.next().ok_or_else(|| std::io::Error::other("no address"))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        stream.set_nodelay(true)?;
        let mut c = Conn { stream, version: 0, controllers: vec![], direct: Default::default(), sent: Default::default() };
        c.send(0, REQUEST_PROTOCOL_VERSION, &CLIENT_PROTOCOL.to_le_bytes())?;
        // Servers older than protocol 1 never answer this request.
        c.stream.set_read_timeout(Some(Duration::from_millis(1000)))?;
        let server = match c.recv(REQUEST_PROTOCOL_VERSION) {
            Ok(b) if b.len() >= 4 => u32::from_le_bytes(b[..4].try_into().unwrap()),
            _ => 0,
        };
        c.stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        c.version = server.min(CLIENT_PROTOCOL);
        c.send(0, SET_CLIENT_NAME, b"LConnect\0")?;
        c.load_controllers()?;
        Ok(c)
    }

    pub fn connect(&self) -> bool {
        let mut conn = self.conn.lock();
        if conn.is_some() {
            return true;
        }
        let mut last = self.last_try.lock();
        if last.map(|t| t.elapsed() < RETRY).unwrap_or(false) {
            return false;
        }
        *last = Some(Instant::now());
        match self.open() {
            Ok(c) => {
                log::info!("Connected to OpenRGB at {}:{} ({} devices)", self.host, self.port, c.controllers.len());
                *conn = Some(c);
                *self.error.lock() = None;
                true
            }
            Err(e) => {
                let msg = format!("OpenRGB not reachable at {}:{} ({e})", self.host, self.port);
                log::debug!("{msg}");
                *self.error.lock() = Some(msg);
                false
            }
        }
    }

    pub fn disconnect(&self) {
        *self.conn.lock() = None;
    }

    fn fail(&self, conn: &mut Option<Conn>, e: std::io::Error) {
        let msg = format!("OpenRGB connection lost ({e})");
        log::warn!("{msg}");
        *self.error.lock() = Some(msg);
        *conn = None;
    }

    pub fn devices(&self) -> Vec<Value> {
        if !self.connect() {
            return vec![];
        }
        let mut guard = self.conn.lock();
        let Some(c) = guard.as_mut() else { return vec![] };
        if let Err(e) = c.drain_notifications() {
            self.fail(&mut guard, e);
            return vec![];
        }
        let c = guard.as_ref().unwrap();
        c.controllers
            .iter()
            .zip(c.labels())
            .map(|(d, label)| {
                let zone_info: Vec<Value> = d
                    .zone_info
                    .iter()
                    .map(|z| json!({"name": z.name, "leds": z.leds, "min": z.min, "max": z.max, "resizable": z.resizable()}))
                    .collect();
                // A device with several zones (a motherboard's headers) or a header whose
                // LED count can be set gets one "part" per zone.
                let parts: Vec<String> =
                    if d.zone_info.len() > 1 || d.zone_info.iter().any(|z| z.resizable()) { (0..d.zone_info.len()).map(zone_part).collect() } else { vec![] };
                json!({
                    "id": device_id(&label),
                    "name": d.name,
                    "label": label,
                    "type": d.type_name,
                    "type_name": d.type_name,
                    "leds": d.leds,
                    "zones": if d.zones.is_empty() { vec![d.leds] } else { d.zones.clone() },
                    "modes": d.modes,
                    "zone_info": zone_info,
                    "parts": parts,
                })
            })
            .collect()
    }

    /// Set how many LEDs a resizable zone has (a motherboard ARGB header). OpenRGB may
    /// forget this when it restarts, so the daemon sends it again whenever it differs.
    pub fn resize_zone(&self, dev_id: &str, zone: usize, size: usize) -> Result<(), String> {
        if !self.connect() {
            return Err(self.error().unwrap_or_else(|| "OpenRGB not reachable".into()));
        }
        let mut guard = self.conn.lock();
        let Some(c) = guard.as_mut() else { return Err("OpenRGB not reachable".into()) };
        let labels = c.labels();
        let Some(pos) = labels.iter().position(|l| device_id(l) == dev_id) else { return Err(format!("{dev_id}: no such OpenRGB device")) };
        let ctl = &c.controllers[pos];
        let Some(z) = ctl.zone_info.get(zone) else { return Err(format!("{dev_id} has no zone {zone}")) };
        if !z.resizable() {
            return Err(format!("{dev_id}: zone '{}' has a fixed LED count ({})", z.name, z.leds));
        }
        let size = size.clamp(z.min, z.max);
        if z.leds == size {
            return Ok(());
        }
        let index = ctl.index;
        let mut payload = Vec::with_capacity(8);
        payload.extend_from_slice(&(zone as i32).to_le_bytes());
        payload.extend_from_slice(&(size as i32).to_le_bytes());
        log::info!("OpenRGB: {dev_id} zone '{}' set to {size} LEDs", z.name);
        let res = c.send(index, RESIZE_ZONE, &payload).and_then(|_| {
            // let the server finish, then read the new layout back
            std::thread::sleep(Duration::from_millis(150));
            c.load_controllers()
        });
        if let Err(e) = res {
            self.fail(&mut guard, e);
            return Err("OpenRGB connection lost".into());
        }
        Ok(())
    }

    pub fn show(&self, dev_id: &str, colors: &[Rgb]) {
        if !self.connect() {
            return;
        }
        let mut guard = self.conn.lock();
        let Some(c) = guard.as_mut() else { return };
        let labels = c.labels();
        let Some(pos) = labels.iter().position(|l| device_id(l) == dev_id) else { return };
        let (index, n) = (c.controllers[pos].index, c.controllers[pos].leds);
        if n == 0 {
            return;
        }
        let frame: Vec<Rgb> = (0..n).map(|i| colors.get(i).copied().unwrap_or((0, 0, 0))).collect();
        if let Some((last, at)) = c.sent.get(dev_id) {
            let age = at.elapsed();
            if (*last == frame && age < RESEND_SAME) || age < MIN_FRAME {
                return;
            }
        }
        c.sent.insert(dev_id.to_string(), (frame.clone(), Instant::now()));
        let res = (|| -> std::io::Result<()> {
            if !c.direct.contains(dev_id) {
                // The server picks the device's Direct mode, else Custom, else Static.
                c.send(index, SET_CUSTOM_MODE, &[])?;
                c.direct.insert(dev_id.to_string());
            }
            let mut payload = Vec::with_capacity(6 + 4 * n);
            payload.extend_from_slice(&((6 + 4 * n) as u32).to_le_bytes());
            payload.extend_from_slice(&(n as u16).to_le_bytes());
            for &(r, g, b) in &frame {
                payload.extend_from_slice(&[r, g, b, 0]);
            }
            c.send(index, UPDATE_LEDS, &payload)
        })();
        if let Err(e) = res {
            self.fail(&mut guard, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_selectors() {
        let l = unique_labels(&["ENE DRAM".into(), "ENE DRAM".into(), "GPU".into()]);
        assert_eq!(l, vec!["ENE DRAM", "ENE DRAM #2", "GPU"]);
        let dev = json!({"id": "openrgb:ENE DRAM #2", "name": "ENE DRAM", "type_name": "dram"});
        assert!(selector_matches("type:ram", &dev));
        assert!(selector_matches("openrgb:ene dram #2", &dev));
        assert!(selector_matches("ENE DRAM", &dev));
        assert!(!selector_matches("type:gpu", &dev));
        assert!(!is_selected(&json!({"name": "Lian Li Universal Screen", "type_name": "ledstrip"}), &["type:ledstrip".into()]));
    }

    #[test]
    fn parse_v4_controller() {
        fn s(out: &mut Vec<u8>, t: &str) {
            out.extend_from_slice(&((t.len() + 1) as u16).to_le_bytes());
            out.extend_from_slice(t.as_bytes());
            out.push(0);
        }
        let mut b = vec![0, 0, 0, 0];
        b.extend_from_slice(&1u32.to_le_bytes());
        for t in ["ENE DRAM", "ENE", "desc", "1.0", "", "I2C"] {
            s(&mut b, t);
        }
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        s(&mut b, "Direct");
        b.extend_from_slice(&[0u8; 4 * 12]);
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        s(&mut b, "DRAM");
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(&8u32.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&8u16.to_le_bytes());
        let c = parse_controller(0, &b, 4).unwrap();
        assert_eq!(c.name, "ENE DRAM");
        assert_eq!(c.type_name, "dram");
        assert_eq!(c.modes, vec!["Direct"]);
        assert_eq!(c.zones, vec![8]);
        assert_eq!(c.leds, 8);
        assert_eq!(c.zone_info, vec![Zone { name: "DRAM".into(), leds: 8, min: 0, max: 0 }]);
        assert!(!c.zone_info[0].resizable());
        assert!(Zone { name: "ARGB 1".into(), leds: 0, min: 0, max: 120 }.resizable());
    }
}
