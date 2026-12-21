//! System sensors from hwmon, DRM sysfs, /proc and nvidia-smi (Linux), or from the
//! Win32 counters, SMBIOS, NVML and the ACPI thermal zone (Windows).

use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Readings that are present (a missing key means "no reading").
pub type Readings = BTreeMap<String, f64>;
/// Readings with explicit gaps, as the status JSON shows them.
pub type Snapshot = BTreeMap<String, Option<f64>>;

pub fn present(s: &Snapshot) -> Readings {
    s.iter().filter_map(|(k, v)| v.map(|v| (k.clone(), v))).collect()
}

const CPU_DRIVERS: &[&str] = &["k10temp", "zenpower", "coretemp", "cpu_thermal", "x86_pkg_temp"];
const CPU_LABEL_PREF: &[&str] = &["Tctl", "Tdie", "Package id 0", "CPU", ""];
const GPU_DRIVERS: &[&str] = &["amdgpu", "nouveau", "i915", "xe", "radeon"];
const MEM_DRIVERS: &[&str] = &["spd5118", "jc42"];
pub const MEMORY_INFO_PATHS: &[&str] = &["/run/lconnect/memory.json"];

/// (key, label, unit), in display order.
pub const METRICS: &[(&str, &str, &str)] = &[
    ("cpu_temp", "CPU", "°C"),
    ("gpu_temp", "GPU", "°C"),
    ("coolant_temp", "Liquid", "°C"),
    ("cpu_load", "CPU load", "%"),
    ("gpu_load", "GPU load", "%"),
    ("ram_used", "RAM", "%"),
    ("mem_temp", "RAM temp", "°C"),
    ("mem_speed", "RAM speed", "MT/s"),
    ("mem_used_gb", "RAM used", "GB"),
    ("cpu_freq", "CPU clock", "MHz"),
    ("pump_rpm", "Pump", "RPM"),
    ("fan_rpm", "Fans", "RPM"),
];

pub fn metric_info(key: &str) -> Option<(&'static str, &'static str)> {
    METRICS.iter().find(|m| m.0 == key).map(|m| (m.1, m.2))
}

fn read(path: &Path) -> Option<String> {
    let s = std::fs::read(path).ok()?;
    let s: String = s.iter().filter(|b| b.is_ascii()).map(|&b| b as char).collect();
    let s = s.trim().to_string();
    Some(s)
}

fn read_milli(path: &Path) -> Option<f64> {
    let v = read(path)?;
    if v.is_empty() {
        return None;
    }
    v.parse::<i64>().ok().map(|n| n as f64 / 1000.0)
}

fn glob_sorted(dir: &str, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.starts_with(prefix) && n.ends_with(suffix)
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn base(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 'hwmon:<driver>/<label>' -> temp*_input path for every temperature input (sorted by key
/// in insertion order as Python's dict keeps it).
pub fn hwmon_sensors() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = vec![];
    for hw in glob_sorted("/sys/class/hwmon", "hwmon", "") {
        let name = read(&hw.join("name")).filter(|s| !s.is_empty()).unwrap_or_else(|| base(&hw));
        for inp in glob_sorted(&hw.to_string_lossy(), "temp", "_input") {
            let label_path = PathBuf::from(inp.to_string_lossy().replace("_input", "_label"));
            let label = read(&label_path).filter(|s| !s.is_empty()).unwrap_or_else(|| base(&inp).replace("_input", ""));
            let mut key = format!("hwmon:{name}/{label}");
            if out.iter().any(|(k, _)| *k == key) {
                key = format!("{key} ({})", base(&hw));
            }
            out.push((key, inp));
        }
    }
    out
}

fn hwmon_get(key: &str) -> Option<PathBuf> {
    hwmon_sensors().into_iter().find(|(k, _)| k == key).map(|(_, p)| p)
}

fn first_hwmon(drivers: &[&str], labels: &[&str]) -> Option<PathBuf> {
    let sensors = hwmon_sensors();
    for drv in drivers {
        for lab in labels {
            for (key, path) in &sensors {
                let rest = &key["hwmon:".len()..];
                let (d, l) = rest.split_once('/').unwrap_or((rest, ""));
                if d == *drv && (lab.is_empty() || l == *lab) {
                    return Some(path.clone());
                }
            }
        }
    }
    None
}

/// temp*_input files of every memory module's sensor (one per DIMM).
pub fn memory_temp_paths() -> Vec<PathBuf> {
    let mut out = vec![];
    for hw in glob_sorted("/sys/class/hwmon", "hwmon", "") {
        if MEM_DRIVERS.contains(&read(&hw.join("name")).unwrap_or_default().as_str()) {
            out.extend(glob_sorted(&hw.to_string_lossy(), "temp", "_input"));
        }
    }
    out
}

fn word(raw: &[u8], off: usize) -> u32 {
    if raw.len() >= off + 2 {
        u16::from_le_bytes([raw[off], raw[off + 1]]) as u32
    } else {
        0
    }
}
fn dword(raw: &[u8], off: usize) -> u32 {
    if raw.len() >= off + 4 {
        u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
    } else {
        0
    }
}

/// Running speed (MT/s) of one SMBIOS type 17 (memory device) entry; None for an empty slot.
pub fn dmi_memory_speed(raw: &[u8]) -> Option<u32> {
    if raw.len() < 0x17 || raw[0] != 17 {
        return None;
    }
    let length = raw[1] as usize;
    let raw = &raw[..length.min(raw.len())];
    if word(raw, 0x0C) == 0 {
        return None;
    }
    let mut configured = if length >= 0x22 { word(raw, 0x20) } else { 0 };
    if configured == 0xFFFF {
        configured = if length >= 0x5C { dword(raw, 0x58) } else { 0 };
    }
    let mut rated = word(raw, 0x15);
    if rated == 0xFFFF {
        rated = if length >= 0x58 { dword(raw, 0x54) } else { 0 };
    }
    let speed = if configured != 0 { configured } else { rated };
    (speed != 0).then_some(speed)
}

/// Memory speed from the SMBIOS tables (readable by root only).
#[cfg(windows)]
pub fn dmi_memory_info(_root: &str) -> Option<Value> {
    let speeds: Vec<u32> = crate::platform::win::smbios_structures(17).iter().filter_map(|raw| dmi_memory_speed(raw)).collect();
    if speeds.is_empty() {
        return None;
    }
    Some(serde_json::json!({"speed_mts": speeds.iter().max(), "modules": speeds.len()}))
}

#[cfg(not(windows))]
pub fn dmi_memory_info(root: &str) -> Option<Value> {
    let mut speeds = vec![];
    for entry in glob_sorted(root, "17-", "") {
        let raw = std::fs::read(entry.join("raw")).ok()?;
        if let Some(v) = dmi_memory_speed(&raw) {
            speeds.push(v);
        }
    }
    if speeds.is_empty() {
        return None;
    }
    Some(serde_json::json!({"speed_mts": speeds.iter().max(), "modules": speeds.len()}))
}

pub fn stored_memory_info() -> Option<Value> {
    for p in MEMORY_INFO_PATHS {
        if let Ok(text) = std::fs::read_to_string(p) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                if v.is_object() && crate::config::truthy(v.get("speed_mts")) {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[cfg(unix)]
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    })
}

#[cfg(windows)]
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names = if bin.to_ascii_lowercase().ends_with(".exe") { vec![bin.to_string()] } else { vec![format!("{bin}.exe"), bin.to_string()] };
    std::env::split_paths(&path).flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>()).find(|p| p.is_file())
}

struct NvidiaSmi {
    binary: Option<PathBuf>,
    cache: Mutex<(Option<Instant>, Option<f64>, Option<f64>)>,
}

impl NvidiaSmi {
    fn new() -> Self {
        NvidiaSmi { binary: which("nvidia-smi"), cache: Mutex::new((None, None, None)) }
    }

    fn read(&self) -> (Option<f64>, Option<f64>) {
        let Some(bin) = &self.binary else { return (None, None) };
        let mut c = self.cache.lock();
        if let Some(at) = c.0 {
            if at.elapsed() < Duration::from_secs(2) {
                return (c.1, c.2);
            }
        }
        let out = run_with_timeout(bin, &["--query-gpu=temperature.gpu,utilization.gpu", "--format=csv,noheader,nounits"], Duration::from_secs(3));
        let parsed = out.and_then(|s| {
            let line = s.lines().next()?.to_string();
            let mut it = line.split(',').map(|x| x.trim().parse::<f64>());
            let t = it.next()?.ok()?;
            let l = it.next()?.ok()?;
            Some((t, l))
        });
        *c = (Some(Instant::now()), parsed.map(|p| p.0), parsed.map(|p| p.1));
        (c.1, c.2)
    }
}

/// Run a command and return its stdout, or None on failure or timeout.
pub fn run_with_timeout(bin: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    use std::process::Stdio;
    let mut child = crate::platform::command(bin).args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(windows)]
fn cpu_times() -> Option<(u64, u64)> {
    crate::platform::win::cpu_times()
}

#[cfg(not(windows))]
fn cpu_times() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let nums: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if nums.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal (guest is already in user)
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().take(8).sum();
    Some((total, idle))
}

pub struct MemInfo {
    pub total: u64,
    pub available: u64,
}

#[cfg(windows)]
pub fn meminfo() -> Option<MemInfo> {
    let (total, available) = crate::platform::win::meminfo()?;
    Some(MemInfo { total, available })
}

#[cfg(not(windows))]
pub fn meminfo() -> Option<MemInfo> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let get = |k: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(k))?;
        line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb * 1024)
    };
    let total = get("MemTotal:")?;
    let available = get("MemAvailable:").or_else(|| Some(get("MemFree:")? + get("Buffers:").unwrap_or(0) + get("Cached:").unwrap_or(0)))?;
    Some(MemInfo { total, available })
}

#[cfg(windows)]
fn cpu_freq() -> Option<f64> {
    crate::platform::win::cpu_freq()
}

#[cfg(not(windows))]
fn cpu_freq() -> Option<f64> {
    let mut vals = vec![];
    for cpu in glob_sorted("/sys/devices/system/cpu", "cpu", "") {
        if let Some(v) = read(&cpu.join("cpufreq/scaling_cur_freq")).and_then(|s| s.parse::<f64>().ok()) {
            vals.push(v / 1000.0);
        }
    }
    if !vals.is_empty() {
        return Some(vals.iter().sum::<f64>() / vals.len() as f64);
    }
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let mhz: Vec<f64> = text.lines().filter(|l| l.starts_with("cpu MHz")).filter_map(|l| l.split(':').nth(1)?.trim().parse().ok()).collect();
    (!mhz.is_empty()).then(|| mhz.iter().sum::<f64>() / mhz.len() as f64)
}

/// Reads named metrics. `extra` holds values the daemon injects (coolant etc.).
pub struct Sensors {
    pub overrides: BTreeMap<String, String>,
    pub extra: Mutex<Readings>,
    nv: NvidiaSmi,
    paths: Mutex<BTreeMap<String, Option<PathBuf>>>,
    mem_speed: Mutex<(Option<Instant>, Option<f64>)>,
    cpu_prev: Mutex<Option<(u64, u64)>>,
    #[cfg(windows)]
    zone: Mutex<Option<Option<crate::platform::win::ThermalZone>>>,
}

impl Sensors {
    pub fn new(overrides: &Value) -> Self {
        let overrides = overrides
            .as_object()
            .map(|m| m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect())
            .unwrap_or_default();
        Sensors {
            overrides,
            extra: Mutex::new(Readings::new()),
            nv: NvidiaSmi::new(),
            paths: Mutex::new(BTreeMap::new()),
            mem_speed: Mutex::new((None, None)),
            cpu_prev: Mutex::new(cpu_times()),
            #[cfg(windows)]
            zone: Mutex::new(None),
        }
    }

    fn choice(&self, metric: &str) -> &str {
        self.overrides.get(metric).map(|s| s.as_str()).unwrap_or("auto")
    }

    fn path(&self, metric: &str) -> Option<PathBuf> {
        if let Some(p) = self.paths.lock().get(metric) {
            return p.clone();
        }
        let choice = self.choice(metric);
        let path = if !choice.is_empty() && choice != "auto" {
            hwmon_get(choice).or_else(|| Path::new(choice).exists().then(|| PathBuf::from(choice)))
        } else if metric == "cpu_temp" {
            first_hwmon(CPU_DRIVERS, CPU_LABEL_PREF)
        } else if metric == "gpu_temp" {
            first_hwmon(GPU_DRIVERS, &["junction", "edge", ""])
        } else {
            None
        };
        self.paths.lock().insert(metric.to_string(), path.clone());
        path
    }

    pub fn read(&self, metric: &str) -> Option<f64> {
        if let Some(v) = self.extra.lock().get(metric) {
            return Some(*v);
        }
        if metric.starts_with("hwmon:") {
            return hwmon_get(metric).and_then(|p| read_milli(&p));
        }
        #[cfg(windows)]
        match metric {
            "gpu_temp" if crate::platform::win::nvml_available() => return crate::platform::win::gpu_temp(),
            "gpu_load" if crate::platform::win::nvml_available() => return crate::platform::win::gpu_load(),
            "cpu_temp" => {
                if let Some(t) = crate::pawnio::readers().cpu_temp() {
                    return Some(t);
                }
                let mut z = self.zone.lock();
                let zone = z.get_or_insert_with(crate::platform::win::ThermalZone::open);
                return zone.as_ref().and_then(|z| z.read());
            }
            "mem_temp" => return crate::pawnio::readers().ram_temp(),
            "acpi" => {
                let mut z = self.zone.lock();
                let zone = z.get_or_insert_with(crate::platform::win::ThermalZone::open);
                return zone.as_ref().and_then(|z| z.read());
            }
            _ => {}
        }
        match metric {
            "cpu_temp" | "gpu_temp" => {
                if let Some(path) = self.path(metric) {
                    if let Some(v) = read_milli(&path) {
                        return Some(v);
                    }
                    self.paths.lock().remove(metric);
                }
                if metric == "gpu_temp" {
                    return self.nv.read().0;
                }
                None
            }
            "cpu_load" => {
                let now = cpu_times()?;
                let mut prev = self.cpu_prev.lock();
                let out = match *prev {
                    Some((t0, i0)) if now.0 > t0 => {
                        let dt = (now.0 - t0) as f64;
                        let di = now.1.saturating_sub(i0) as f64;
                        Some(((1.0 - di / dt) * 1000.0).round() / 10.0)
                    }
                    _ => Some(0.0),
                };
                *prev = Some(now);
                out.map(|v| v.clamp(0.0, 100.0))
            }
            "gpu_load" => {
                for card in glob_sorted("/sys/class/drm", "card", "") {
                    if let Some(v) = read(&card.join("device/gpu_busy_percent")).and_then(|s| s.parse::<f64>().ok()) {
                        return Some(v);
                    }
                }
                self.nv.read().1
            }
            "ram_used" => {
                let m = meminfo()?;
                Some((((m.total - m.available) as f64 / m.total as f64) * 1000.0).round() / 10.0)
            }
            "mem_used_gb" => {
                let m = meminfo()?;
                Some((m.total - m.available) as f64 / 1e9)
            }
            "mem_temp" => self.mem_temp(),
            "mem_speed" => self.memory_speed(),
            "cpu_freq" => cpu_freq(),
            _ => None,
        }
    }

    fn mem_temp(&self) -> Option<f64> {
        let choice = self.choice("mem_temp");
        if !choice.is_empty() && choice != "auto" {
            let p = hwmon_get(choice).or_else(|| Path::new(choice).exists().then(|| PathBuf::from(choice)))?;
            return read_milli(&p);
        }
        memory_temp_paths().iter().filter_map(|p| read_milli(p)).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))))
    }

    fn memory_speed(&self) -> Option<f64> {
        let mut st = self.mem_speed.lock();
        if st.1.is_some() || st.0.map(|a| a.elapsed() < Duration::from_secs(60)).unwrap_or(false) {
            return st.1;
        }
        let info = dmi_memory_info("/sys/firmware/dmi/entries").or_else(stored_memory_info);
        let value = info.and_then(|i| crate::config::num(i.get("speed_mts")?));
        *st = (Some(Instant::now()), value);
        value
    }

    pub fn snapshot(&self, metrics: Option<&[&str]>) -> Snapshot {
        let names: Vec<&str> = metrics.map(|m| m.to_vec()).unwrap_or_else(|| METRICS.iter().map(|m| m.0).collect());
        names.into_iter().map(|m| (m.to_string(), self.read(m))).collect()
    }
}

/// Why the CPU or RAM temperature is missing (Windows), for the app to show.
pub fn problems() -> Vec<String> {
    #[cfg(windows)]
    {
        crate::pawnio::readers().problems()
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

pub fn available_sources() -> Vec<String> {
    let mut out = vec!["auto".to_string()];
    out.extend(hwmon_sensors().into_iter().map(|(k, _)| k));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmi_speed() {
        let mut raw = vec![0u8; 0x5C];
        raw[0] = 17;
        raw[1] = 0x5C;
        raw[0x0C] = 0x00;
        raw[0x0D] = 0x40; // 16 GB
        raw[0x15..0x17].copy_from_slice(&4800u16.to_le_bytes());
        raw[0x20..0x22].copy_from_slice(&6000u16.to_le_bytes());
        assert_eq!(dmi_memory_speed(&raw), Some(6000));
        raw[0x20..0x22].copy_from_slice(&0xFFFFu16.to_le_bytes());
        raw[0x58..0x5C].copy_from_slice(&8000u32.to_le_bytes());
        assert_eq!(dmi_memory_speed(&raw), Some(8000));
        raw[0x0C] = 0;
        raw[0x0D] = 0;
        assert_eq!(dmi_memory_speed(&raw), None);
    }
}
