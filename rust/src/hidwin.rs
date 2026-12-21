//! HID transport for Windows.
//!
//! On Linux the drivers claim the USB interface with libusb. On Windows a HID-class
//! interface belongs to Windows' own HID driver, and libusb can't claim it without
//! swapping the driver (Zadig), which would also break the vendor apps. So when the
//! interface a driver wants is a HID interface, `UsbBulk` sends the same bytes as HID
//! reports through hid.dll instead. Non-HID interfaces (the LCD's bulk pipe) still go
//! through libusb, which needs the WinUSB driver on that interface.

#[cfg(windows)]
use crate::usbio::{UsbError, UsbResult};
#[cfg(windows)]
use parking_lot::Mutex;

/// What the report descriptor says about the reports' layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportLayout {
    /// The device numbers its reports, so the first byte of every report is its id.
    pub uses_ids: bool,
    /// Largest output report, in bytes, without the id byte.
    pub out_bytes: usize,
    /// Largest input report, in bytes, without the id byte.
    pub in_bytes: usize,
}

/// Parse just enough of a HID report descriptor for `ReportLayout`.
pub fn parse_report_descriptor(d: &[u8]) -> ReportLayout {
    use std::collections::HashMap;
    let mut size: u32 = 0;
    let mut count: u32 = 0;
    let mut id: u32 = 0;
    let mut stack: Vec<(u32, u32, u32)> = vec![];
    let mut out_bits: HashMap<u32, u32> = HashMap::new();
    let mut in_bits: HashMap<u32, u32> = HashMap::new();
    let mut uses_ids = false;
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        if b == 0xFE {
            // long item: FE size tag data...
            let n = d.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + n;
            continue;
        }
        let n = [0usize, 1, 2, 4][(b & 3) as usize];
        let mut v: u32 = 0;
        for k in 0..n {
            v |= (d.get(i + 1 + k).copied().unwrap_or(0) as u32) << (8 * k);
        }
        match b & 0xFC {
            0x74 => size = v,
            0x94 => count = v,
            0x84 => {
                id = v;
                uses_ids = true;
            }
            0xA4 => stack.push((size, count, id)),
            0xB4 => {
                if let Some((s, c, r)) = stack.pop() {
                    size = s;
                    count = c;
                    id = r;
                }
            }
            0x90 => *out_bits.entry(id).or_default() += size * count,
            0x80 => *in_bits.entry(id).or_default() += size * count,
            _ => {}
        }
        i += 1 + n;
    }
    let bytes = |m: &HashMap<u32, u32>| m.values().map(|b| b.div_ceil(8) as usize).max().unwrap_or(0);
    ReportLayout { uses_ids, out_bytes: bytes(&out_bits), in_bytes: bytes(&in_bits) }
}

/// Split a driver's write into the HID reports Windows wants: one report per call,
/// a 0 id byte in front when the device doesn't number its reports. Returns
/// (report bytes, how many of `data`'s bytes it carries).
pub fn next_report(layout: &ReportLayout, data: &[u8]) -> (Vec<u8>, usize) {
    if layout.uses_ids {
        let n = if layout.out_bytes > 0 { data.len().min(layout.out_bytes + 1) } else { data.len() };
        (data[..n].to_vec(), n)
    } else {
        let n = if layout.out_bytes > 0 { data.len().min(layout.out_bytes) } else { data.len() };
        let mut r = Vec::with_capacity(n + 1);
        r.push(0);
        r.extend_from_slice(&data[..n]);
        (r, n)
    }
}

/// A HidApi that has only looked at these VID:PIDs (pid 0 = any). Reading every HID
/// device's strings, as a full listing does, can stall on some other busy device.
#[cfg(windows)]
pub fn hid_api(ids: &[(u16, u16)]) -> hidapi::HidResult<hidapi::HidApi> {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(hidapi::HidApi::disable_device_discovery);
    let mut api = hidapi::HidApi::new()?;
    for &(vid, pid) in ids {
        api.add_devices(vid, pid)?;
    }
    Ok(api)
}

#[cfg(windows)]
pub struct HidPort {
    dev: Mutex<hidapi::HidDevice>,
    pub layout: ReportLayout,
    pub path: String,
}

// SAFETY: the hidapi handle is only used under the Mutex.
#[cfg(windows)]
unsafe impl Send for HidPort {}
#[cfg(windows)]
unsafe impl Sync for HidPort {}

#[cfg(windows)]
impl HidPort {
    /// Find the HID collection for `interface` of the `index`th device with this VID:PID.
    /// Ok(None) means the interface isn't HID (use libusb).
    pub fn open(vid: u16, pid: u16, interface: u8, index: usize, name: &str) -> UsbResult<Option<HidPort>> {
        // Only look closely at this VID:PID: reading every HID device's strings can
        // stall on some other busy device.
        let api = hid_api(&[(vid, pid)]).map_err(|e| UsbError(format!("{name}: HID unavailable ({e})")))?;
        let mut cands: Vec<(bool, String, hidapi::HidDevice, ReportLayout)> = vec![];
        let mut seen_hid = false;
        for info in api.device_list() {
            if info.vendor_id() != vid || info.product_id() != pid {
                continue;
            }
            let ifn = info.interface_number();
            if !(ifn == interface as i32 || (ifn < 0 && interface == 0)) {
                continue;
            }
            seen_hid = true;
            let Ok(dev) = info.open_device(&api) else { continue };
            let mut buf = vec![0u8; 4096];
            let layout = match dev.get_report_descriptor(&mut buf) {
                Ok(n) => parse_report_descriptor(&buf[..n]),
                Err(_) => ReportLayout::default(),
            };
            if layout.out_bytes == 0 && layout.in_bytes == 0 {
                continue;
            }
            let vendor = info.usage_page() >= 0xFF00;
            cands.push((!vendor, info.path().to_string_lossy().into_owned(), dev, layout));
        }
        if cands.is_empty() {
            if seen_hid {
                return Err(UsbError(format!("{name}: HID interface found but it can't be opened (is L-Connect, NZXT CAM or TRCC still running?)")));
            }
            return Ok(None);
        }
        // vendor-defined collections first, then a stable order
        cands.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let pick = if index < cands.len() { index } else { 0 };
        let (_, path, dev, layout) = cands.swap_remove(pick);
        log::info!("{name}: using HID {path} (report ids: {}, out {} B, in {} B)", layout.uses_ids, layout.out_bytes, layout.in_bytes);
        Ok(Some(HidPort { dev: Mutex::new(dev), layout, path }))
    }

    pub fn write(&self, data: &[u8], name: &str) -> UsbResult<usize> {
        let (report, carried) = next_report(&self.layout, data);
        let d = self.dev.lock();
        d.write(&report).map_err(|e| UsbError(format!("{name}: HID write failed: {e}")))?;
        Ok(carried)
    }

    /// One input report; None on timeout. Returns the whole report even when it is
    /// longer than `size` (libusb would hand it over packet by packet).
    pub fn read(&self, size: usize, timeout_ms: u64, name: &str) -> UsbResult<Option<Vec<u8>>> {
        let cap = size.max(self.layout.in_bytes + 1).max(64);
        let mut buf = vec![0u8; cap];
        let d = self.dev.lock();
        match d.read_timeout(&mut buf, timeout_ms.min(i32::MAX as u64) as i32) {
            Ok(0) => Ok(None),
            Ok(n) => {
                buf.truncate(n);
                Ok(Some(buf))
            }
            Err(e) => Err(UsbError(format!("{name}: HID read failed: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vendor page, 64-byte in and out, no report ids (Nuvoton-style dongle / MC-3).
    const PLAIN64: &[u8] = &[
        0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x40, 0x09, 0x01, 0x81, 0x02, 0x95, 0x40, 0x09,
        0x01, 0x91, 0x02, 0xC0,
    ];
    // Numbered reports: id 0x26 with 511 output bytes, id 0xFF with 63 input bytes (NZXT-style).
    const NUMBERED: &[u8] = &[
        0x06, 0x72, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x75, 0x08, 0x85, 0x26, 0x96, 0xFF, 0x01, 0x09, 0x01, 0x91, 0x02, 0x85, 0xFF, 0x95, 0x3F, 0x09, 0x01,
        0x81, 0x02, 0xC0,
    ];

    #[test]
    fn layouts() {
        assert_eq!(parse_report_descriptor(PLAIN64), ReportLayout { uses_ids: false, out_bytes: 64, in_bytes: 64 });
        assert_eq!(parse_report_descriptor(NUMBERED), ReportLayout { uses_ids: true, out_bytes: 511, in_bytes: 63 });
    }

    #[test]
    fn reports() {
        let plain = parse_report_descriptor(PLAIN64);
        let data: Vec<u8> = (0..100u8).collect();
        let (r, n) = next_report(&plain, &data);
        assert_eq!((r.len(), n, r[0], r[1]), (65, 64, 0, 0));
        let (r, n) = next_report(&plain, &data[64..]);
        assert_eq!((r.len(), n, r[1]), (37, 36, 64));
        let num = parse_report_descriptor(NUMBERED);
        let pkt = [0x26u8, 0x04, 0x10, 0x00];
        assert_eq!(next_report(&num, &pkt), (pkt.to_vec(), 4));
    }
}
