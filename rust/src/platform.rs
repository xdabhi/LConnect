//! Small OS differences kept in one place, so the rest of the crate reads the same on
//! Linux and Windows.

use std::path::PathBuf;
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// A `Command` that opens no console window on Windows (the daemon runs without one, and
/// every nvidia-smi or ffmpeg it starts would otherwise flash a window).
pub fn command(bin: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Start a program that outlives us (the daemon, started from the app).
pub fn spawn_detached(mut c: Command) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    c.spawn()
}

/// A binary that ships next to the running one (`lconnect` / `lconnect-gui`).
pub fn sibling_exe(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(&file))).filter(|p| p.exists())
}

/// A helper program (ffmpeg): next to our exe first, then PATH, then (Windows) the
/// folder winget links programs into, which a process started before the install
/// doesn't have on its PATH yet.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    if let Some(p) = sibling_exe(name) {
        return Some(p);
    }
    if let Some(p) = crate::sensors::which(name) {
        return Some(p);
    }
    #[cfg(windows)]
    {
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(l).join(r"Microsoft\WinGet\Links").join(format!("{name}.exe"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// OpenRGB.exe: the config's openrgb.path, next to us, the usual install folders,
/// PATH or winget's links.
#[cfg(windows)]
pub fn find_openrgb(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = configured.filter(|p| !p.is_empty()).map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("OpenRGB"))) {
        dirs.push(d);
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(v) = std::env::var_os(var) {
            dirs.push(PathBuf::from(v).join("OpenRGB"));
        }
    }
    if let Some(v) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&v).join(r"Programs\OpenRGB"));
        dirs.push(PathBuf::from(&v).join("OpenRGB"));
    }
    dirs.into_iter().map(|d| d.join("OpenRGB.exe")).find(|p| p.is_file()).or_else(|| find_tool("OpenRGB"))
}

/// Per-user folder for settings: ~/.config on Linux, %APPDATA% on Windows.
pub fn config_base() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("APPDATA").filter(|s| !s.is_empty()) {
            return PathBuf::from(p);
        }
    }
    std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::config::home().join(".config"))
}

/// Per-user folder for caches and state: ~/.local/state on Linux, %LOCALAPPDATA% on Windows.
pub fn state_base() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
            return PathBuf::from(p);
        }
    }
    std::env::var("XDG_STATE_HOME").ok().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| crate::config::home().join(".local/state"))
}

/// Vendor programs that grab the same controllers (Windows): L-Connect 3 and its
/// background service, NZXT CAM, Thermalright TRCC. Empty elsewhere.
pub fn conflicting_programs() -> Vec<String> {
    #[cfg(windows)]
    {
        const NAMES: &[&str] = &["l-connect", "lconnect3", "nzxt cam", "trcc"];
        let out = command("tasklist").args(["/FO", "CSV", "/NH"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let mut found: Vec<String> = out
            .lines()
            .filter_map(|l| l.split(',').next().map(|n| n.trim_matches('"').to_string()))
            .filter(|n| {
                let l = n.to_ascii_lowercase();
                NAMES.iter().any(|k| l.starts_with(k)) && l != "lconnect.exe" && l != "lconnect-gui.exe"
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

/// " (still running: X, Y)" for error messages, or "".
pub fn conflict_note() -> String {
    let p = conflicting_programs();
    if p.is_empty() {
        String::new()
    } else {
        format!(" Still running: {}. Stop them first (see WINDOWS.md).", p.join(", "))
    }
}

/// How to start the daemon, for "not running" messages.
pub fn start_hint() -> &'static str {
    if cfg!(windows) {
        "start LConnect from the Start menu or run: lconnect-gui --tray"
    } else {
        "systemctl --user start lconnect   (or: lconnect daemon)"
    }
}

/// Whether this process runs as administrator (elevated).
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, (&mut e as *mut TOKEN_ELEVATION).cast(), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        windows_sys::Win32::Foundation::CloseHandle(token);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// The signed-in user's SID as text (S-1-5-21-...).
#[cfg(windows)]
pub fn user_sid() -> Option<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len);
        windows_sys::Win32::Foundation::CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s) == 0 || s.is_null() {
            return None;
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        windows_sys::Win32::Foundation::LocalFree(s.cast());
        Some(out)
    }
}

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const TASK: &str = "LConnect";

/// Task Scheduler entry that starts `lconnect-gui --tray` at sign-in with the
/// highest rights the user has, so an admin user gets CPU and RAM temperatures
/// without a UAC prompt. No time limit, and it keeps running on battery.
#[cfg(windows)]
fn task_xml(gui: &std::path::Path) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>LConnect background mode (fans, lighting, AIO screen)</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>--tray</Arguments></Exec></Actions>
</Task>
"#,
        esc(&gui.display().to_string()),
        user = esc(&user)
    )
}

#[cfg(windows)]
fn task_exists() -> bool {
    command("schtasks").args(["/Query", "/TN", TASK]).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Start LConnect at sign-in. As administrator: a scheduled task that runs it as
/// administrator (needed for CPU and RAM temperatures). Otherwise: the HKCU Run key.
/// Linux uses the systemd unit instead, so this is Windows-only.
#[cfg(windows)]
pub fn set_autostart(on: bool) -> anyhow::Result<()> {
    if on && is_elevated() {
        let gui = sibling_exe("lconnect-gui").ok_or_else(|| anyhow::anyhow!("lconnect-gui.exe is not next to this program"))?;
        let path = std::env::temp_dir().join("lconnect-task.xml");
        // schtasks wants the XML as UTF-16 with a byte order mark
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(task_xml(&gui).encode_utf16().flat_map(|u| u.to_le_bytes()));
        std::fs::write(&path, bytes)?;
        let out = command("schtasks").args(["/Create", "/TN", TASK, "/XML"]).arg(&path).arg("/F").output()?;
        let _ = std::fs::remove_file(&path);
        if !out.status.success() {
            anyhow::bail!("schtasks failed: {}{}", String::from_utf8_lossy(&out.stdout).trim(), String::from_utf8_lossy(&out.stderr).trim());
        }
        // one way in only
        let _ = command("reg").args(["delete", RUN_KEY, "/v", "LConnect", "/f"]).output();
        return Ok(());
    }
    if !on && task_exists() {
        let out = command("schtasks").args(["/Delete", "/TN", TASK, "/F"]).output()?;
        if !out.status.success() {
            anyhow::bail!("Removing the scheduled task needs LConnect running as administrator: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
    }
    const KEY: &str = RUN_KEY;
    let out = if on {
        let gui = sibling_exe("lconnect-gui").ok_or_else(|| anyhow::anyhow!("lconnect-gui.exe is not next to this program"))?;
        let value = format!("\"{}\" --tray", gui.display());
        command("reg").args(["add", KEY, "/v", "LConnect", "/t", "REG_SZ", "/d", &value, "/f"]).output()?
    } else {
        command("reg").args(["delete", KEY, "/v", "LConnect", "/f"]).output()?
    };
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // deleting a value that isn't there is fine
        if on || !msg.to_ascii_lowercase().contains("unable to find") {
            anyhow::bail!("reg.exe failed: {msg}");
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn autostart_enabled() -> bool {
    task_exists()
        || command("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "LConnect"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
pub mod win {
    //! Windows system readings (no driver, no admin): CPU load, memory, CPU clock,
    //! SMBIOS memory speed, NVIDIA GPU through NVML, and the ACPI thermal zone.

    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::FILETIME;

    fn ft(f: &FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    /// (total, idle) in 100 ns units, like /proc/stat's sums.
    pub fn cpu_times() -> Option<(u64, u64)> {
        use windows_sys::Win32::System::Threading::GetSystemTimes;
        let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut kernel = idle;
        let mut user = idle;
        // SAFETY: three valid out pointers.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        // kernel time includes idle time
        Some((ft(&kernel) + ft(&user), ft(&idle)))
    }

    pub fn meminfo() -> Option<(u64, u64)> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: MEMORYSTATUSEX is plain data; dwLength must be set before the call.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
            return None;
        }
        Some((m.ullTotalPhys, m.ullAvailPhys))
    }

    /// Average current clock in MHz (CallNtPowerInformation / ProcessorInformation).
    pub fn cpu_freq() -> Option<f64> {
        use windows_sys::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Ppi {
            number: u32,
            max_mhz: u32,
            current_mhz: u32,
            mhz_limit: u32,
            max_idle_state: u32,
            current_idle_state: u32,
        }
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(512);
        let mut buf = vec![Ppi::default(); n];
        let size = (n * std::mem::size_of::<Ppi>()) as u32;
        // SAFETY: the buffer holds n PROCESSOR_POWER_INFORMATION records.
        let st = unsafe { CallNtPowerInformation(ProcessorInformation, std::ptr::null(), 0, buf.as_mut_ptr().cast(), size) };
        if st != 0 {
            return None;
        }
        let v: Vec<f64> = buf.iter().filter(|p| p.current_mhz > 0).map(|p| p.current_mhz as f64).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    }

    /// The raw SMBIOS table, split into structures (each with its string set).
    pub fn smbios_structures(kind: u8) -> Vec<Vec<u8>> {
        use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;
        const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
        // SAFETY: a null buffer asks for the size; then a buffer of that size.
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
        if size < 8 {
            return vec![];
        }
        let mut buf = vec![0u8; size as usize];
        let got = unsafe { GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr().cast(), size) };
        if got < 8 {
            return vec![];
        }
        // RawSMBIOSData: 4 bytes of version info, u32 length, then the table
        let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        let table = &buf[8..(8 + len).min(buf.len())];
        split_smbios(table, kind)
    }

    pub fn split_smbios(table: &[u8], kind: u8) -> Vec<Vec<u8>> {
        let mut out = vec![];
        let mut i = 0;
        while i + 4 <= table.len() {
            let t = table[i];
            let flen = table[i + 1] as usize;
            if flen < 4 || i + flen > table.len() {
                break;
            }
            // strings end with a double NUL
            let mut j = i + flen;
            while j + 1 < table.len() && !(table[j] == 0 && table[j + 1] == 0) {
                j += 1;
            }
            let end = (j + 2).min(table.len());
            if t == kind {
                out.push(table[i..end].to_vec());
            }
            if t == 127 {
                break;
            }
            i = end;
        }
        out
    }

    // ---- NVML (nvml.dll ships with the NVIDIA driver; loaded only if present) ----

    type NvmlInit = unsafe extern "C" fn() -> i32;
    type NvmlHandle = unsafe extern "C" fn(u32, *mut *mut core::ffi::c_void) -> i32;
    type NvmlTemp = unsafe extern "C" fn(*mut core::ffi::c_void, u32, *mut u32) -> i32;
    type NvmlUtil = unsafe extern "C" fn(*mut core::ffi::c_void, *mut [u32; 2]) -> i32;

    struct Nvml {
        dev: usize,
        temp: NvmlTemp,
        util: NvmlUtil,
    }

    fn nvml() -> Option<&'static Nvml> {
        static N: OnceLock<Option<Nvml>> = OnceLock::new();
        N.get_or_init(|| unsafe { load_nvml() }).as_ref()
    }

    unsafe fn load_nvml() -> Option<Nvml> {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let mut lib = std::ptr::null_mut();
        let mut candidates: Vec<std::path::PathBuf> = vec!["nvml.dll".into()];
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            candidates.push(std::path::Path::new(&pf).join(r"NVIDIA Corporation\NVSMI\nvml.dll"));
        }
        for c in candidates {
            let w: Vec<u16> = c.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
            lib = LoadLibraryW(w.as_ptr());
            if !lib.is_null() {
                break;
            }
        }
        if lib.is_null() {
            return None;
        }
        let sym = |n: &[u8]| GetProcAddress(lib, n.as_ptr());
        let init: NvmlInit = std::mem::transmute(sym(b"nvmlInit_v2\0")?);
        let handle: NvmlHandle = std::mem::transmute(sym(b"nvmlDeviceGetHandleByIndex_v2\0")?);
        let temp: NvmlTemp = std::mem::transmute(sym(b"nvmlDeviceGetTemperature\0")?);
        let util: NvmlUtil = std::mem::transmute(sym(b"nvmlDeviceGetUtilizationRates\0")?);
        if init() != 0 {
            return None;
        }
        let mut dev = std::ptr::null_mut();
        if handle(0, &mut dev) != 0 || dev.is_null() {
            return None;
        }
        log::info!("NVIDIA GPU readings through NVML");
        Some(Nvml { dev: dev as usize, temp, util })
    }

    pub fn nvml_available() -> bool {
        nvml().is_some()
    }

    pub fn gpu_temp() -> Option<f64> {
        let n = nvml()?;
        let mut t = 0u32;
        // SAFETY: handle from nvmlDeviceGetHandleByIndex; 0 = NVML_TEMPERATURE_GPU.
        (unsafe { (n.temp)(n.dev as *mut _, 0, &mut t) } == 0).then_some(t as f64)
    }

    pub fn gpu_load() -> Option<f64> {
        let n = nvml()?;
        let mut u = [0u32; 2]; // nvmlUtilization_t { gpu, memory }
        (unsafe { (n.util)(n.dev as *mut _, &mut u) } == 0).then_some(u[0] as f64)
    }

    // ---- ACPI thermal zone through PDH (often the closest Windows gets to a CPU
    // temperature without a kernel driver; some boards report a fixed value) ----

    pub struct ThermalZone {
        query: isize,
        counter: isize,
    }

    // SAFETY: PDH handles may be used from any thread; access is serialised by a Mutex.
    unsafe impl Send for ThermalZone {}

    impl ThermalZone {
        pub fn open() -> Option<Self> {
            use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW};
            let mut q = 0isize;
            // SAFETY: out pointers are valid; the path is NUL-terminated.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut q as *mut isize as _) != 0 {
                    return None;
                }
                let path: Vec<u16> = r"\Thermal Zone Information(*)\Temperature".encode_utf16().chain([0]).collect();
                let mut c = 0isize;
                if PdhAddEnglishCounterW(q as _, path.as_ptr(), 0, &mut c as *mut isize as _) != 0 {
                    return None;
                }
                PdhCollectQueryData(q as _);
                Some(ThermalZone { query: q, counter: c })
            }
        }

        /// Hottest zone in °C.
        pub fn read(&self) -> Option<f64> {
            use windows_sys::Win32::System::Performance::{PdhCollectQueryData, PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE};
            unsafe {
                if PdhCollectQueryData(self.query as _) != 0 {
                    return None;
                }
                let mut size = 0u32;
                let mut count = 0u32;
                PdhGetFormattedCounterArrayW(self.counter as _, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
                if size == 0 {
                    return None;
                }
                let mut buf = vec![0u8; size as usize];
                let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                if PdhGetFormattedCounterArrayW(self.counter as _, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                    return None;
                }
                let mut best: Option<f64> = None;
                for i in 0..count as usize {
                    let it = &*items.add(i);
                    let k = it.FmtValue.Anonymous.doubleValue;
                    // reported in kelvin
                    let c = k - 273.15;
                    if (1.0..130.0).contains(&c) {
                        best = Some(best.map_or(c, |b: f64| b.max(c)));
                    }
                }
                best.map(|c| (c * 10.0).round() / 10.0)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn smbios_split() {
            // type 17 (len 4) + "A\0\0", type 127 end
            let t = [17u8, 4, 0, 0, b'A', 0, 0, 127, 4, 0, 0, 0, 0];
            let s = super::split_smbios(&t, 17);
            assert_eq!(s.len(), 1);
            assert_eq!(s[0], vec![17, 4, 0, 0, b'A', 0, 0]);
        }
    }
}
