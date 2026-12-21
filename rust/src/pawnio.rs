//! CPU and RAM temperatures on Windows through PawnIO.
//!
//! Windows lets no ordinary program read the Ryzen's temperature register or the
//! DDR5 modules' temperature sensors. PawnIO is a signed driver (OpenRGB installs it
//! for RAM lighting; LibreHardwareMonitor and FanControl use it too) that runs small
//! signed modules. LConnect loads two of them from the `pawnio` folder next to the
//! exe: AMDFamily17.bin (reads the CPU's SMN registers) and SmbusPIIX4.bin (the AMD
//! chipset's SMBus, where the DIMMs' SPD5118 hubs and their sensors sit). Only
//! programs running as administrator may open the driver.
//!
//! SMBus traffic is shared with OpenRGB (it writes the RAM's lighting over the same
//! bus), so every transfer holds the system-wide mutex the other tools use.

use std::path::PathBuf;

/// Temperature in °C from AMD's THM_TCON_CUR_TMP register (SMN 0x59800), as Linux's
/// k10temp and LibreHardwareMonitor read it: bits 31:21 in 1/8 °C, minus 49 °C when
/// the range-select bit (19) or both TJ_SEL bits (17:16) are set.
pub fn amd_tctl(raw: u32) -> f64 {
    let mut t = (raw >> 21) as f64 * 0.125;
    if raw & 0x80000 != 0 || raw & 0x30000 == 0x30000 {
        t -= 49.0;
    }
    t
}

/// SPD5118 temperature register (MR49/MR50, read as one little-endian word): an
/// 11-bit two's complement value in bits 12:2, 0.25 °C per step.
pub fn spd5118_temp(word: u16) -> f64 {
    let v = ((word >> 2) & 0x7FF) as i32;
    let v = if v & 0x400 != 0 { v - 0x800 } else { v };
    v as f64 * 0.25
}

pub fn module_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("pawnio"))).unwrap_or_else(|| PathBuf::from("pawnio"))
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use parking_lot::Mutex;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const DEVICE_TYPE: u32 = 41394 << 16;
    const IOCTL_LOAD: u32 = DEVICE_TYPE | (0x821 << 2);
    const IOCTL_EXECUTE: u32 = DEVICE_TYPE | (0x841 << 2);
    const NAME_LEN: usize = 32;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// One PawnIO handle with one module loaded.
    pub struct Module {
        handle: HANDLE,
        pub name: String,
    }

    // SAFETY: the handle is only used for DeviceIoControl, which is thread-safe; callers
    // serialise access anyway.
    unsafe impl Send for Module {}
    unsafe impl Sync for Module {}

    impl Module {
        /// Open the driver and load `<exe dir>\pawnio\<file>`.
        pub fn load(file: &str) -> Result<Module, String> {
            let path = super::module_dir().join(file);
            let blob = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let dev = wide(r"\\?\GLOBALROOT\Device\PawnIO");
            // SAFETY: valid NUL-terminated path, no security attributes or template.
            let handle = unsafe {
                CreateFileW(dev.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut())
            };
            if handle == INVALID_HANDLE_VALUE {
                let e = unsafe { GetLastError() };
                return Err(match e {
                    2 | 3 => "PawnIO isn't installed (OpenRGB installs it)".to_string(),
                    5 => "PawnIO needs LConnect to run as administrator".to_string(),
                    e => format!("cannot open PawnIO (Windows error {e})"),
                });
            }
            let m = Module { handle, name: file.to_string() };
            let mut ret = 0u32;
            // SAFETY: blob outlives the call; no output buffer.
            let ok = unsafe { DeviceIoControl(handle, IOCTL_LOAD, blob.as_ptr().cast(), blob.len() as u32, std::ptr::null_mut(), 0, &mut ret, std::ptr::null_mut()) };
            if ok == 0 {
                let e = unsafe { GetLastError() };
                return Err(format!("PawnIO refused {file} (Windows error {e}; wrong chipset or CPU?)"));
            }
            Ok(m)
        }

        /// Run one of the module's functions; Err holds the Windows error code.
        pub fn execute(&self, func: &str, input: &[u64], out_len: usize) -> Result<Vec<u64>, u32> {
            let mut inbuf = vec![0u8; NAME_LEN + input.len() * 8];
            let n = func.len().min(NAME_LEN - 1);
            inbuf[..n].copy_from_slice(&func.as_bytes()[..n]);
            for (i, v) in input.iter().enumerate() {
                inbuf[NAME_LEN + i * 8..NAME_LEN + i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
            let mut out = vec![0u64; out_len];
            let mut ret = 0u32;
            // SAFETY: both buffers are valid for the given sizes.
            let ok = unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_EXECUTE,
                    inbuf.as_ptr().cast(),
                    inbuf.len() as u32,
                    out.as_mut_ptr().cast(),
                    (out_len * 8) as u32,
                    &mut ret,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(unsafe { GetLastError() });
            }
            out.truncate(ret as usize / 8);
            Ok(out)
        }
    }

    impl Drop for Module {
        fn drop(&mut self) {
            // SAFETY: we own the handle.
            unsafe { CloseHandle(self.handle) };
        }
    }

    /// Whether this is an AMD Zen (family 17h or newer) CPU.
    // __cpuid became safe in newer Rust; older compilers still want the block
    #[allow(unused_unsafe)]
    fn amd_zen() -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::__cpuid;
            // SAFETY: cpuid is always available on x86_64.
            let v = unsafe { __cpuid(0) };
            let vendor: Vec<u8> = [v.ebx, v.edx, v.ecx].iter().flat_map(|r| r.to_le_bytes()).collect();
            if vendor != b"AuthenticAMD" {
                return false;
            }
            let f = unsafe { __cpuid(1) }.eax;
            let family = ((f >> 8) & 0xF) + if (f >> 8) & 0xF == 0xF { (f >> 20) & 0xFF } else { 0 };
            family >= 0x17
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    }

    pub struct CpuTemp {
        m: Module,
    }

    impl CpuTemp {
        pub fn open() -> Result<CpuTemp, String> {
            if !amd_zen() {
                return Err("CPU temperature through PawnIO is only done for AMD Ryzen CPUs".into());
            }
            let m = Module::load("AMDFamily17.bin")?;
            let me = CpuTemp { m };
            me.read().ok_or_else(|| "AMDFamily17 module loaded but the temperature register didn't answer".to_string())?;
            Ok(me)
        }

        pub fn read(&self) -> Option<f64> {
            let raw = self.m.execute("ioctl_read_smn", &[0x0005_9800], 1).ok()?;
            let t = super::amd_tctl(*raw.first()? as u32);
            (-20.0..150.0).contains(&t).then_some((t * 10.0).round() / 10.0)
        }
    }

    /// The SMBus mutex HWiNFO, OpenRGB, LibreHardwareMonitor and others share.
    struct BusLock(HANDLE);

    impl BusLock {
        fn take(timeout_ms: u32) -> Option<BusLock> {
            static MUTEX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let h = *MUTEX.get_or_init(|| {
                let name = wide(r"Global\Access_SMBUS.HTP.Method");
                // SAFETY: valid name; the handle lives for the process.
                unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) as usize }
            }) as HANDLE;
            if h.is_null() {
                return None;
            }
            // SAFETY: valid mutex handle.
            let r = unsafe { WaitForSingleObject(h, timeout_ms) };
            (r == WAIT_OBJECT_0 || r == WAIT_ABANDONED).then_some(BusLock(h))
        }
    }

    impl Drop for BusLock {
        fn drop(&mut self) {
            // SAFETY: we hold it.
            unsafe { ReleaseMutex(self.0) };
        }
    }

    const SMBUS_READ: u64 = 1;
    const BYTE_DATA: u64 = 2;
    const WORD_DATA: u64 = 3;

    pub struct RamTemp {
        m: Module,
        dimms: Vec<u8>,
        last: Mutex<Option<(Instant, Option<f64>)>>,
    }

    impl RamTemp {
        fn read_reg(m: &Module, addr: u8, cmd: u8, word: bool) -> Option<u16> {
            let mut input = [0u64; 9];
            input[0] = addr as u64;
            input[1] = SMBUS_READ;
            input[2] = cmd as u64;
            input[3] = if word { WORD_DATA } else { BYTE_DATA };
            let out = m.execute("ioctl_smbus_xfer", &input, 5).ok()?;
            let v = *out.first()?;
            Some(if word { (v & 0xFFFF) as u16 } else { (v & 0xFF) as u16 })
        }

        /// SPD5118 hubs answer at 0x50-0x57 with MR0 = 0x51, MR1 = 0x18.
        fn find_dimms(m: &Module) -> Vec<u8> {
            let Some(_lock) = BusLock::take(1000) else { return vec![] };
            (0x50u8..=0x57)
                .filter(|&a| Self::read_reg(m, a, 0, false) == Some(0x51) && Self::read_reg(m, a, 1, false) == Some(0x18))
                .collect()
        }

        pub fn open() -> Result<RamTemp, String> {
            let mut last_err = String::new();
            for port in [0u64, 1] {
                let m = Module::load("SmbusPIIX4.bin")?;
                // the module starts on port 0; a failed select only matters for port 1
                if m.execute("ioctl_piix4_port_sel", &[port], 1).is_err() && port != 0 {
                    continue;
                }
                let dimms = Self::find_dimms(&m);
                if !dimms.is_empty() {
                    log::info!("RAM temperature: SPD5118 at {:02x?} (SMBus port {port})", dimms);
                    return Ok(RamTemp { m, dimms, last: Mutex::new(None) });
                }
                last_err = format!("no DDR5 temperature sensor answered on SMBus port {port}");
            }
            Err(last_err)
        }

        pub fn dimms(&self) -> &[u8] {
            &self.dimms
        }

        /// Hottest DIMM in °C, read at most every 2 s.
        pub fn read(&self) -> Option<f64> {
            let mut last = self.last.lock();
            if let Some((at, v)) = *last {
                if at.elapsed() < Duration::from_secs(2) {
                    return v;
                }
            }
            let v = (|| {
                let _lock = BusLock::take(200)?;
                self.dimms
                    .iter()
                    .filter_map(|&a| Self::read_reg(&self.m, a, 0x31, true).map(super::spd5118_temp))
                    .filter(|t| (-20.0..125.0).contains(t))
                    .fold(None, |acc: Option<f64>, t| Some(acc.map_or(t, |a| a.max(t))))
            })();
            *last = Some((Instant::now(), v));
            v
        }
    }

    /// Lazily opened readers, retried once a minute while they fail.
    pub struct Readers {
        cpu: Mutex<(Option<Instant>, Option<CpuTemp>, Option<String>)>,
        ram: Mutex<(Option<Instant>, Option<RamTemp>, Option<String>)>,
    }

    /// One set for the process, so a config reload doesn't reopen the driver.
    pub fn readers() -> &'static Readers {
        static R: std::sync::OnceLock<Readers> = std::sync::OnceLock::new();
        R.get_or_init(|| Readers { cpu: Mutex::new((None, None, None)), ram: Mutex::new((None, None, None)) })
    }

    fn due(at: Option<Instant>) -> bool {
        at.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true)
    }

    impl Readers {
        pub fn cpu_temp(&self) -> Option<f64> {
            let mut s = self.cpu.lock();
            if s.1.is_none() && due(s.0) {
                s.0 = Some(Instant::now());
                match CpuTemp::open() {
                    Ok(c) => {
                        log::info!("CPU temperature through PawnIO");
                        s.1 = Some(c);
                        s.2 = None;
                    }
                    Err(e) => {
                        if s.2.as_deref() != Some(e.as_str()) {
                            log::warn!("CPU temperature: {e}");
                        }
                        s.2 = Some(e);
                    }
                }
            }
            s.1.as_ref().and_then(|c| c.read())
        }

        pub fn ram_temp(&self) -> Option<f64> {
            let mut s = self.ram.lock();
            if s.1.is_none() && due(s.0) {
                s.0 = Some(Instant::now());
                match RamTemp::open() {
                    Ok(r) => {
                        s.1 = Some(r);
                        s.2 = None;
                    }
                    Err(e) => {
                        if s.2.as_deref() != Some(e.as_str()) {
                            log::warn!("RAM temperature: {e}");
                        }
                        s.2 = Some(e);
                    }
                }
            }
            s.1.as_ref().and_then(|r| r.read())
        }

        /// Why a reading is missing, for the app and diag.
        pub fn problems(&self) -> Vec<String> {
            let mut out = vec![];
            if let Some(e) = &self.cpu.lock().2 {
                out.push(format!("CPU temperature: {e}"));
            }
            if let Some(e) = &self.ram.lock().2 {
                out.push(format!("RAM temperature: {e}"));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tctl() {
        // 50.0 °C, no offset
        assert_eq!(amd_tctl(400 << 21), 50.0);
        // range select: 99 - 49
        assert_eq!(amd_tctl((792 << 21) | 0x80000), 50.0);
    }

    #[test]
    fn spd5118() {
        // 40.25 °C = 161 steps, stored in bits 12:2
        assert_eq!(spd5118_temp(161 << 2), 40.25);
        // -1 °C = -4 steps
        assert_eq!(spd5118_temp(((0x800 - 4) as u16) << 2), -1.0);
    }
}
