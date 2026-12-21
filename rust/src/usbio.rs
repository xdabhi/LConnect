//! Small libusb wrapper shared by all drivers.
//!
//! All Lian Li devices used here talk over interface 0 with OUT endpoint 0x01
//! and IN endpoint 0x81 (bulk on the LCD panels, interrupt on some dongles; the
//! transfer type is taken from the descriptor). Other devices pass their own
//! endpoints (the Thermalright LED controllers write to 0x02).

use parking_lot::{ReentrantMutex, ReentrantMutexGuard, RwLock};
use rusb::{Device, DeviceHandle, GlobalContext, TransferType, UsbContext};
use std::time::Duration;

pub const EP_OUT: u8 = 0x01;
pub const EP_IN: u8 = 0x81;
pub const DEFAULT_TIMEOUT_MS: u64 = 1000;

#[derive(Debug, Clone)]
pub struct UsbError(pub String);

impl std::fmt::Display for UsbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for UsbError {}

pub type UsbResult<T> = Result<T, UsbError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbLocation {
    pub vid: u16,
    pub pid: u16,
    pub bus: u8,
    pub address: u8,
    pub port_path: Vec<u8>,
    pub serial: Option<String>,
}

impl UsbLocation {
    pub fn key(&self) -> String {
        if let Some(s) = &self.serial {
            return format!("{:04x}:{:04x}:{}", self.vid, self.pid, s);
        }
        let ports = if self.port_path.is_empty() {
            self.address.to_string()
        } else {
            self.port_path.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".")
        };
        format!("{:04x}:{:04x}@{}-{}", self.vid, self.pid, self.bus, ports)
    }

    pub fn ports(&self) -> String {
        self.port_path.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".")
    }
}

/// Read the serial the kernel cached; avoids EP0 stalls on some panels.
#[cfg(target_os = "linux")]
fn sysfs_serial(dev: &Device<GlobalContext>) -> Option<String> {
    let ports = dev.port_numbers().ok()?;
    if ports.is_empty() {
        return None;
    }
    let p = ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".");
    let s = std::fs::read_to_string(format!("/sys/bus/usb/devices/{}-{}/serial", dev.bus_number(), p)).ok()?;
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(not(target_os = "linux"))]
fn sysfs_serial(_dev: &Device<GlobalContext>) -> Option<String> {
    None
}

pub fn locate(dev: &Device<GlobalContext>) -> UsbLocation {
    let desc = dev.device_descriptor().ok();
    UsbLocation {
        vid: desc.as_ref().map(|d| d.vendor_id()).unwrap_or(0),
        pid: desc.as_ref().map(|d| d.product_id()).unwrap_or(0),
        bus: dev.bus_number(),
        address: dev.address(),
        port_path: dev.port_numbers().unwrap_or_default(),
        serial: sysfs_serial(dev),
    }
}

/// Whether libusb can start at all.  rusb's global context panics when it
/// can't (no /dev/bus/usb, e.g. in a sandbox), so check with a private one first.
pub fn usb_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| match rusb::Context::new() {
        Ok(_) => true,
        Err(e) => {
            log::warn!("libusb is not available: {e}");
            false
        }
    })
}

pub fn find_all(ids: &[(u16, u16)]) -> Vec<Device<GlobalContext>> {
    if !usb_available() {
        return vec![];
    }
    let list = device_list();
    let mut found = vec![];
    // keep the order of `ids`, like pyusb's per-id find
    for &(vid, pid) in ids {
        for (dev, dvid, dpid) in list.iter() {
            if *dvid == vid && *dpid == pid {
                found.push(dev.clone());
            }
        }
    }
    found
}

/// All USB devices with their ids. A hotplug scan asks for each kind of device in
/// turn; listing the bus once per second instead of once per question keeps the
/// scan cheap (on Windows every listing walks the whole device tree).
type Listed = Vec<(Device<GlobalContext>, u16, u16)>;

fn device_list() -> Listed {
    use std::time::Instant;
    static CACHE: parking_lot::Mutex<Option<(Instant, Listed)>> = parking_lot::Mutex::new(None);
    let mut c = CACHE.lock();
    if let Some((at, list)) = c.as_ref() {
        if at.elapsed() < Duration::from_millis(1000) {
            return list.clone();
        }
    }
    let Ok(list) = GlobalContext::default().devices() else { return vec![] };
    let out: Vec<_> = list
        .iter()
        .filter_map(|dev| dev.device_descriptor().ok().map(|d| (dev.clone(), d.vendor_id(), d.product_id())))
        .collect();
    *c = Some((Instant::now(), out.clone()));
    out
}

fn transfer_type(dev: &Device<GlobalContext>, interface: u8, ep: u8) -> TransferType {
    let try_cfg = |cfg: rusb::ConfigDescriptor| {
        for iface in cfg.interfaces() {
            for alt in iface.descriptors() {
                if alt.interface_number() != interface {
                    continue;
                }
                for e in alt.endpoint_descriptors() {
                    if e.address() == ep {
                        return Some(e.transfer_type());
                    }
                }
            }
        }
        None
    };
    dev.active_config_descriptor()
        .ok()
        .and_then(try_cfg)
        .or_else(|| dev.config_descriptor(0).ok().and_then(try_cfg))
        .unwrap_or(TransferType::Bulk)
}

enum Open {
    Usb {
        handle: DeviceHandle<GlobalContext>,
        out_type: TransferType,
        in_type: TransferType,
    },
    /// Windows: the interface is HID, so the bytes go out as HID reports.
    #[cfg(windows)]
    Hid(crate::hidwin::HidPort),
}

/// Which of the devices with this VID:PID `dev` is (0 for the first).
#[cfg_attr(not(windows), allow(dead_code))]
fn index_of(dev: &Device<GlobalContext>, vid: u16, pid: u16) -> usize {
    let ports = dev.port_numbers().unwrap_or_default();
    find_all(&[(vid, pid)])
        .iter()
        .position(|d| d.bus_number() == dev.bus_number() && d.port_numbers().unwrap_or_default() == ports)
        .unwrap_or(0)
}

/// One claimed interface with a (re-entrant) lock around every transaction.
pub struct UsbBulk {
    pub name: String,
    pub interface: u8,
    pub ep_out: u8,
    pub ep_in: u8,
    pub location: UsbLocation,
    lock: ReentrantMutex<()>,
    inner: RwLock<Option<Open>>,
}

impl UsbBulk {
    pub fn new(dev: &Device<GlobalContext>, name: &str) -> UsbResult<Self> {
        Self::with_endpoints(dev, name, 0, EP_OUT, EP_IN)
    }

    pub fn with_endpoints(dev: &Device<GlobalContext>, name: &str, interface: u8, ep_out: u8, ep_in: u8) -> UsbResult<Self> {
        let me = UsbBulk {
            name: name.to_string(),
            interface,
            ep_out,
            ep_in,
            location: locate(dev),
            lock: ReentrantMutex::new(()),
            inner: RwLock::new(None),
        };
        let open = me.open(dev)?;
        *me.inner.write() = Some(open);
        Ok(me)
    }

    fn open(&self, dev: &Device<GlobalContext>) -> UsbResult<Open> {
        #[cfg(windows)]
        {
            let loc = &self.location;
            if let Some(h) = crate::hidwin::HidPort::open(loc.vid, loc.pid, self.interface, index_of(dev, loc.vid, loc.pid), &self.name)? {
                return Ok(Open::Hid(h));
            }
        }
        let hint = if cfg!(windows) {
            "It isn't a HID device, so Windows needs the WinUSB driver on it (Zadig), and L-Connect must be closed."
        } else {
            "Check the udev rules and the lconnect group."
        };
        let handle = dev.open().map_err(|e| {
            let hint = match e {
                // Windows: WinUSB lets one program at a time open a device
                rusb::Error::Access | rusb::Error::Busy if cfg!(windows) => {
                    "Another program has it open: quit L-Connect 3 completely (tray icon too) and check Task Manager for its background processes and services."
                }
                rusb::Error::NotSupported | rusb::Error::NotFound if cfg!(windows) => {
                    "Windows has no WinUSB driver on it, so no program but its vendor's can talk to it. Send `lconnect diag` before changing drivers."
                }
                _ => hint,
            };
            UsbError(format!("{}: cannot open ({e}). {hint}", self.name))
        })?;
        if let Ok(true) = handle.kernel_driver_active(self.interface) {
            if handle.detach_kernel_driver(self.interface).is_ok() {
                log::debug!("{}: detached kernel driver", self.name);
            }
        }
        if handle.active_configuration().unwrap_or(0) == 0 {
            if let Err(e) = handle.set_active_configuration(1) {
                log::debug!("{}: set_configuration failed: {e}", self.name);
            }
        }
        // Deliberately no SET_INTERFACE: the wireless dongles drop the next OUT packet after it.
        handle.claim_interface(self.interface).map_err(|e| {
            UsbError(format!(
                "{}: cannot claim interface ({e}). Is another program (L-Connect, OpenRGB, another lconnect) using it?",
                self.name
            ))
        })?;
        log::info!("{} opened at bus {} addr {}", self.name, dev.bus_number(), dev.address());
        Ok(Open::Usb {
            handle,
            out_type: transfer_type(dev, self.interface, self.ep_out),
            in_type: transfer_type(dev, self.interface, self.ep_in),
        })
    }

    /// Hold this while doing a multi-step exchange; every single transfer also takes it.
    pub fn lock(&self) -> ReentrantMutexGuard<'_, ()> {
        self.lock.lock()
    }

    pub fn close(&self) {
        let _g = self.lock.lock();
        if let Some(Open::Usb { handle, .. }) = self.inner.write().take() {
            let _ = handle.release_interface(self.interface);
        }
    }

    /// Re-find the device at the same port and claim it again.
    pub fn reopen(&self) -> UsbResult<()> {
        let _g = self.lock.lock();
        self.close();
        let loc = &self.location;
        for dev in find_all(&[(loc.vid, loc.pid)]) {
            if dev.bus_number() == loc.bus && dev.port_numbers().unwrap_or_default() == loc.port_path {
                let open = self.open(&dev)?;
                #[allow(irrefutable_let_patterns)]
                if let Open::Usb { handle, .. } = &open {
                    for ep in [self.ep_out, self.ep_in] {
                        let _ = handle.clear_halt(ep);
                    }
                }
                *self.inner.write() = Some(open);
                return Ok(());
            }
        }
        Err(UsbError(format!("{}: device disappeared", self.name)))
    }

    pub fn write(&self, data: &[u8], timeout_ms: u64) -> UsbResult<usize> {
        let _g = self.lock.lock();
        let guard = self.inner.read();
        let open = guard.as_ref().ok_or_else(|| UsbError(format!("{}: not open", self.name)))?;
        let t = Duration::from_millis(timeout_ms);
        let (handle, out_type) = match open {
            Open::Usb { handle, out_type, .. } => (handle, *out_type),
            #[cfg(windows)]
            Open::Hid(h) => return h.write(data, &self.name),
        };
        let r = match out_type {
            TransferType::Interrupt => handle.write_interrupt(self.ep_out, data, t),
            _ => handle.write_bulk(self.ep_out, data, t),
        };
        r.map_err(|e| UsbError(format!("{}: write failed: {e}", self.name)))
    }

    pub fn write_default(&self, data: &[u8]) -> UsbResult<usize> {
        self.write(data, DEFAULT_TIMEOUT_MS)
    }

    pub fn write_full(&self, data: &[u8], timeout_ms: u64) -> UsbResult<()> {
        let _g = self.lock.lock();
        let mut sent = 0;
        while sent < data.len() {
            let n = self.write(&data[sent..], timeout_ms)?;
            if n == 0 {
                return Err(UsbError(format!("{}: short write", self.name)));
            }
            sent += n;
        }
        Ok(())
    }

    /// None on timeout.
    pub fn read(&self, size: usize, timeout_ms: u64) -> UsbResult<Option<Vec<u8>>> {
        let _g = self.lock.lock();
        let guard = self.inner.read();
        let open = guard.as_ref().ok_or_else(|| UsbError(format!("{}: not open", self.name)))?;
        let (handle, in_type) = match open {
            Open::Usb { handle, in_type, .. } => (handle, *in_type),
            #[cfg(windows)]
            Open::Hid(h) => return h.read(size, timeout_ms.max(1), &self.name),
        };
        let mut buf = vec![0u8; size];
        let t = Duration::from_millis(timeout_ms.max(1));
        let r = match in_type {
            TransferType::Interrupt => handle.read_interrupt(self.ep_in, &mut buf, t),
            _ => handle.read_bulk(self.ep_in, &mut buf, t),
        };
        match r {
            Ok(n) => {
                buf.truncate(n);
                Ok(Some(buf))
            }
            Err(rusb::Error::Timeout) => Ok(None),
            Err(e) => Err(UsbError(format!("{}: read failed: {e}", self.name))),
        }
    }

    /// Drain stale replies so the next read belongs to the next command.
    pub fn flush(&self) {
        let _g = self.lock.lock();
        for _ in 0..64 {
            match self.read(64, 5) {
                Ok(Some(d)) if !d.is_empty() => continue,
                _ => return,
            }
        }
    }

    pub fn read_until_silence(&self, max_bytes: usize, first_timeout_ms: u64, chunk_timeout_ms: u64) -> UsbResult<Vec<u8>> {
        let _g = self.lock.lock();
        let mut buf = Vec::new();
        let mut timeout = first_timeout_ms;
        while buf.len() < max_bytes {
            // 64-byte reads: on interrupt endpoints a larger buffer waits for more
            // packets and libusb drops the partial data on timeout.
            match self.read(64, timeout)? {
                Some(chunk) if !chunk.is_empty() => buf.extend_from_slice(&chunk),
                _ => break,
            }
            timeout = chunk_timeout_ms;
        }
        buf.truncate(max_bytes);
        Ok(buf)
    }

    /// Write one command, read its reply and flush leftovers, all under the lock.
    pub fn exchange(&self, packet: &[u8], timeout_ms: u64, reply_timeout_ms: u64) -> UsbResult<Option<Vec<u8>>> {
        let _g = self.lock.lock();
        self.write_full(packet, timeout_ms)?;
        let reply = self.read(512, reply_timeout_ms)?;
        self.flush();
        Ok(reply)
    }
}

impl Drop for UsbBulk {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// What the drivers need from a USB endpoint pair, so tests can swap in a fake device.
pub trait Transport: Send + Sync {
    fn lock(&self) -> ReentrantMutexGuard<'_, ()>;
    fn write(&self, data: &[u8], timeout_ms: u64) -> UsbResult<usize>;
    fn read(&self, size: usize, timeout_ms: u64) -> UsbResult<Option<Vec<u8>>>;
    fn flush(&self);
    fn read_until_silence(&self, max_bytes: usize, first_timeout_ms: u64, chunk_timeout_ms: u64) -> UsbResult<Vec<u8>>;
    fn reopen(&self) -> UsbResult<()>;
    fn close(&self);
}

impl Transport for UsbBulk {
    fn lock(&self) -> ReentrantMutexGuard<'_, ()> {
        UsbBulk::lock(self)
    }
    fn write(&self, data: &[u8], timeout_ms: u64) -> UsbResult<usize> {
        UsbBulk::write(self, data, timeout_ms)
    }
    fn read(&self, size: usize, timeout_ms: u64) -> UsbResult<Option<Vec<u8>>> {
        UsbBulk::read(self, size, timeout_ms)
    }
    fn flush(&self) {
        UsbBulk::flush(self)
    }
    fn read_until_silence(&self, max_bytes: usize, first_timeout_ms: u64, chunk_timeout_ms: u64) -> UsbResult<Vec<u8>> {
        UsbBulk::read_until_silence(self, max_bytes, first_timeout_ms, chunk_timeout_ms)
    }
    fn reopen(&self) -> UsbResult<()> {
        UsbBulk::reopen(self)
    }
    fn close(&self) {
        UsbBulk::close(self)
    }
}
