//! The LConnect daemon: owns the USB devices and applies the configuration.
//! Same behaviour and IPC protocol as lconnect/service.py, so the Python CLI
//! and GUI work against it and the Rust CLI works against the Python daemon.

use crate::config::{self, Get};
use crate::devices::lcd::LcdPanel;
use crate::devices::led_ring::LedRing;
use crate::devices::nzxt::{self, NzxtRgb};
use crate::devices::thermalright as tr;
use crate::devices::wireless::{build_aio_params, mac_str, AioInputs, WirelessController, WirelessDevice};
use crate::effects;
use crate::devices::wireless::Rgb;
use crate::ipc::{Dispatch, IpcServer};
use crate::openrgb::{is_lconnect_owned, is_selected, zone_part, OpenRgbBridge};
use crate::sensors::{available_sources, present, Sensors, Snapshot};
use crate::usbio::{find_all, locate};
use crate::{ids, layout, render};
use parking_lot::{Condvar, Mutex, RwLock};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const STREAM_FPS: f64 = 30.0;

fn pct_to_pwm(pct: f64) -> i64 {
    (pct.clamp(0.0, 100.0) * 2.55).round() as i64
}

/// A stable text key for a JSON value (serde_json sorts object keys).
type SyncPlan = (String, Vec<(String, Vec<Vec<Rgb>>, u32)>);

fn spec_key(v: &Value) -> String {
    v.to_string()
}

struct Target {
    kind: &'static str,
    id: String,
    zones: Vec<usize>,
    spec: Value,
    cl: Option<effects::ClLayout>,
    /// Strips per zone (0 = light LED by LED): effects then move strip by strip.
    rows: Vec<usize>,
}

pub struct Service {
    pub config_path: PathBuf,
    cfg: Mutex<Value>,
    sensors: RwLock<Arc<Sensors>>,
    wireless: Mutex<Option<Arc<WirelessController>>>,
    wireless_retry: Mutex<Option<Instant>>,
    /// Windows: the OpenRGB server we started (hidden) for the RAM, and when.
    #[cfg(windows)]
    openrgb_child: Mutex<(Option<std::process::Child>, Option<Instant>)>,
    panels: Mutex<BTreeMap<String, Arc<LcdPanel>>>,
    rings: Mutex<BTreeMap<String, Arc<LedRing>>>,
    boards: Mutex<BTreeMap<String, Arc<NzxtRgb>>>,
    coolers: Mutex<BTreeMap<String, Arc<tr::ThermalrightLed>>>,
    cooler_rejected: Mutex<BTreeSet<String>>,
    openrgb: Mutex<Arc<OpenRgbBridge>>,
    values: Mutex<Snapshot>,
    smoothed: Mutex<BTreeMap<String, f64>>,
    cooling_state: Mutex<BTreeMap<String, Value>>,
    errors: Mutex<BTreeMap<String, String>>,
    light_dirty: AtomicBool,
    applied_light: Mutex<BTreeMap<String, String>>,
    /// Wireless uploads: id -> (seen on the device, resends, effect key).
    light_confirm: Mutex<BTreeMap<String, (bool, u32, String)>>,
    /// Device sequencing: (settings key, each device's frames and interval).
    sync_cache: Mutex<Option<SyncPlan>>,
    /// The dongle's RGB clock: (ticks of 0.625 ms, when read).
    sync_clock: Mutex<(u64, Instant)>,
    sync_clock_read: Mutex<Option<Instant>>,
    screen_frames: Mutex<BTreeMap<String, f64>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    stop: Mutex<bool>,
    stop_cv: Condvar,
}

impl Service {
    pub fn new(config_path: Option<PathBuf>) -> anyhow::Result<Arc<Self>> {
        let config_path = config_path.unwrap_or_else(config::config_path);
        let cfg = config::load(Some(config_path.as_path()))?;
        let sensors = Sensors::new(cfg.get("sensors").unwrap_or(&Value::Null));
        let o = cfg.get("openrgb").cloned().unwrap_or(Value::Null);
        let bridge = OpenRgbBridge::new(o.s_or("host", "127.0.0.1"), o.f_or("port", 6742.0) as u16);
        Ok(Arc::new(Service {
            config_path,
            cfg: Mutex::new(cfg),
            sensors: RwLock::new(Arc::new(sensors)),
            wireless: Mutex::new(None),
            wireless_retry: Mutex::new(None),
            #[cfg(windows)]
            openrgb_child: Mutex::new((None, None)),
            panels: Mutex::new(BTreeMap::new()),
            rings: Mutex::new(BTreeMap::new()),
            boards: Mutex::new(BTreeMap::new()),
            coolers: Mutex::new(BTreeMap::new()),
            cooler_rejected: Mutex::new(BTreeSet::new()),
            openrgb: Mutex::new(Arc::new(bridge)),
            values: Mutex::new(Snapshot::new()),
            smoothed: Mutex::new(BTreeMap::new()),
            cooling_state: Mutex::new(BTreeMap::new()),
            errors: Mutex::new(BTreeMap::new()),
            light_dirty: AtomicBool::new(true),
            applied_light: Mutex::new(BTreeMap::new()),
            light_confirm: Mutex::new(BTreeMap::new()),
            sync_cache: Mutex::new(None),
            sync_clock: Mutex::new((0, Instant::now())),
            sync_clock_read: Mutex::new(None),
            screen_frames: Mutex::new(BTreeMap::new()),
            threads: Mutex::new(Vec::new()),
            stop: Mutex::new(false),
            stop_cv: Condvar::new(),
        }))
    }

    fn cfg(&self) -> Value {
        self.cfg.lock().clone()
    }

    fn sensors(&self) -> Arc<Sensors> {
        self.sensors.read().clone()
    }

    fn bridge(&self) -> Arc<OpenRgbBridge> {
        self.openrgb.lock().clone()
    }

    fn set_error(&self, key: &str, msg: impl Into<String>) {
        self.errors.lock().insert(key.to_string(), msg.into());
    }

    fn clear_error(&self, key: &str) {
        self.errors.lock().remove(key);
    }

    pub fn stopped(&self) -> bool {
        *self.stop.lock()
    }

    /// Sleep up to `d`; returns true if the daemon is stopping.
    fn wait(&self, d: Duration) -> bool {
        let mut st = self.stop.lock();
        if !*st {
            self.stop_cv.wait_for(&mut st, d);
        }
        *st
    }

    pub fn request_stop(&self) {
        *self.stop.lock() = true;
        self.stop_cv.notify_all();
    }

    fn spawn(self: &Arc<Self>, name: &str, f: impl FnOnce(Arc<Self>) + Send + 'static) {
        let me = Arc::clone(self);
        match std::thread::Builder::new().name(name.into()).spawn(move || f(me)) {
            Ok(h) => self.threads.lock().push(h),
            Err(e) => log::error!("cannot start thread {name}: {e}"),
        }
    }

    // ------------------------------------------------------------------
    // lifecycle

    /// Run until SIGTERM/SIGINT.  SIGHUP reloads the config file.
    pub fn run(self: &Arc<Self>) -> anyhow::Result<()> {
        let term = Arc::new(AtomicBool::new(false));
        let hup = Arc::new(AtomicBool::new(false));
        for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
            signal_hook::flag::register(sig, Arc::clone(&term))?;
        }
        #[cfg(unix)]
        signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(&hup))?;

        self.scan();
        self.spawn("control", |s| s.loop_every(Duration::from_secs(1), |s| s.control_tick()));
        self.spawn("hotplug", |s| s.loop_every(Duration::from_secs(5), |s| s.scan()));
        self.spawn("lighting", |s| s.lighting_loop());
        let me = Arc::clone(self);
        let dispatch: Dispatch = Arc::new(move |req: &Value| Ok(me.handle(req)));
        let ipc = IpcServer::start(dispatch)?;
        log::info!("LConnect daemon running (config: {}, socket: {})", self.config_path.display(), ipc.path.display());
        while !self.wait(Duration::from_millis(200)) {
            if term.load(Ordering::SeqCst) {
                break;
            }
            if hup.swap(false, Ordering::SeqCst) {
                log::info!("SIGHUP: reloading {}", self.config_path.display());
                self.reload();
            }
        }
        ipc.stop();
        self.shutdown();
        Ok(())
    }

    pub fn shutdown(&self) {
        log::info!("Shutting down");
        self.request_stop();
        let threads: Vec<_> = self.threads.lock().drain(..).collect();
        for t in threads {
            let _ = t.join();
        }
        if let Some(w) = self.wireless.lock().take() {
            w.close();
        }
        for p in self.panels.lock().values() {
            p.close();
        }
        for r in self.rings.lock().values() {
            r.close();
        }
        for b in self.boards.lock().values() {
            b.close();
        }
        for c in self.coolers.lock().values() {
            c.close();
        }
        self.bridge().disconnect();
        #[cfg(windows)]
        if let Some(mut c) = self.openrgb_child.lock().0.take() {
            log::info!("Stopping the OpenRGB server LConnect started");
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Windows: no NixOS service runs OpenRGB, so when LConnect is meant to drive
    /// OpenRGB devices (the RAM) and no server answers, start OpenRGB itself as a
    /// headless SDK server (no window, no tray icon). It inherits our rights, so with
    /// LConnect running as administrator it can reach the RAM. An OpenRGB the user
    /// started is left alone; ours is stopped with LConnect. `openrgb.launch: false`
    /// turns this off, `openrgb.path` points at a non-standard install.
    #[cfg(windows)]
    fn ensure_openrgb(&self, cfg: &Value) {
        let o = cfg.get("openrgb").cloned().unwrap_or(Value::Null);
        if !config::truthy(o.get("enabled").or(Some(&json!(true))))
            || !config::truthy(o.get("launch").or(Some(&json!(true))))
            || config::openrgb_selectors(cfg).is_empty()
        {
            return;
        }
        let host = o.s_or("host", "127.0.0.1").to_string();
        if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") || self.bridge().connected() {
            return;
        }
        let mut st = self.openrgb_child.lock();
        if let Some(c) = st.0.as_mut() {
            match c.try_wait() {
                Ok(None) => return, // still starting up (detection takes a while)
                _ => {
                    log::warn!("The OpenRGB server LConnect started has exited");
                    st.0 = None;
                }
            }
        }
        if st.1.map(|t| t.elapsed() < Duration::from_secs(60)).unwrap_or(false) {
            return;
        }
        // the server may just not be up yet if something else started it
        if std::net::TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, o.f_or("port", 6742.0) as u16).into(), Duration::from_millis(300)).is_ok() {
            return;
        }
        st.1 = Some(Instant::now());
        let Some(exe) = crate::platform::find_openrgb(o.get("path").and_then(|p| p.as_str())) else {
            self.set_error("openrgb-launch", "OpenRGB isn't installed where LConnect looks (set openrgb.path in the config), so the RAM can't be lit");
            return;
        };
        let port = (o.f_or("port", 6742.0) as u16).to_string();
        let mut cmd = crate::platform::command(&exe);
        // command-line options alone = no window; --server keeps it running
        cmd.args(["--server", "--server-port", &port]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        match cmd.spawn() {
            Ok(c) => {
                log::info!("Started OpenRGB in the background: {}", exe.display());
                self.clear_error("openrgb-launch");
                st.0 = Some(c);
            }
            Err(e) => self.set_error("openrgb-launch", format!("cannot start OpenRGB ({}): {e}", exe.display())),
        }
    }

    fn loop_every(self: &Arc<Self>, interval: Duration, f: impl Fn(&Arc<Self>)) {
        while !self.stopped() {
            let start = Instant::now();
            if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))) {
                log::error!("{} failed: {:?}", std::thread::current().name().unwrap_or("loop"), e.downcast_ref::<String>());
            }
            let left = interval.saturating_sub(start.elapsed()).max(Duration::from_millis(50));
            if self.wait(left) {
                break;
            }
        }
    }

    pub fn reload(&self) {
        match config::load(Some(self.config_path.as_path())) {
            Ok(cfg) => self.set_config(cfg, false),
            Err(e) => log::warn!("reload failed: {e}"),
        }
    }

    pub fn set_config(&self, cfg: Value, save: bool) {
        let merged = config::merge(&config::default_config(), &cfg);
        {
            let mut cur = self.cfg.lock();
            *cur = merged.clone();
        }
        *self.sensors.write() = Arc::new(Sensors::new(merged.get("sensors").unwrap_or(&Value::Null)));
        let o = merged.get("openrgb").cloned().unwrap_or(Value::Null);
        let (host, port) = (o.s_or("host", "127.0.0.1").to_string(), o.f_or("port", 6742.0) as u16);
        {
            let mut b = self.openrgb.lock();
            if b.host != host || b.port != port {
                b.disconnect();
                *b = Arc::new(OpenRgbBridge::new(&host, port));
            }
        }
        self.cooler_rejected.lock().clear(); // a forced model may now apply
        if save {
            if let Err(e) = config::save(&merged, Some(self.config_path.as_path())) {
                log::warn!("cannot save config: {e}");
                self.set_error("config", format!("cannot save {}: {e}", self.config_path.display()));
            } else {
                self.clear_error("config");
            }
        }
        self.light_dirty.store(true, Ordering::SeqCst);
    }

    // ------------------------------------------------------------------
    // devices

    pub fn scan(self: &Arc<Self>) {
        #[cfg(windows)]
        self.ensure_openrgb(&self.cfg());
        // A dongle that doesn't answer takes up to ~90 s to give up on; don't retry
        // that on every 5 s scan.
        let wait_wireless = self.wireless_retry.lock().map(|t| t.elapsed() < Duration::from_secs(60)).unwrap_or(false);
        if self.wireless.lock().is_none() && !wait_wireless && WirelessController::present() {
            match WirelessController::open() {
                Ok(w) => {
                    let me = Arc::downgrade(self);
                    w.add_listener(Box::new(move || {
                        if let Some(s) = me.upgrade() {
                            s.light_dirty.store(true, Ordering::SeqCst);
                        }
                    }));
                    w.start();
                    *self.wireless.lock() = Some(w);
                    self.clear_error("wireless");
                }
                Err(e) => {
                    *self.wireless_retry.lock() = Some(Instant::now());
                    self.set_error("wireless", format!("{e}{}", crate::platform::conflict_note()));
                }
            }
        }
        for (vidpid, model) in ids::LCD_MODELS {
            for dev in find_all(&[*vidpid]) {
                let key = locate(&dev).key();
                if self.panels.lock().contains_key(&key) {
                    continue;
                }
                let panel = match LcdPanel::open(&dev, *model).and_then(|p| p.initialize().map(|_| p)) {
                    Ok(p) => Arc::new(p),
                    Err(e) => {
                        self.set_error(&key, format!("{}: {e}{}", model.name, crate::platform::conflict_note()));
                        log::warn!("Cannot open {}: {e}", model.name);
                        continue;
                    }
                };
                self.panels.lock().insert(key.clone(), panel);
                self.clear_error(&key);
                let k = key.clone();
                self.spawn(&format!("screen-{key}"), move |s| s.screen_worker(&k));
                self.light_dirty.store(true, Ordering::SeqCst);
            }
        }
        for dev in find_all(&[ids::US88_LED_ID]) {
            let key = locate(&dev).key();
            if self.rings.lock().contains_key(&key) {
                continue;
            }
            match LedRing::open(&dev) {
                Ok(r) => {
                    self.rings.lock().insert(key, Arc::new(r));
                    self.light_dirty.store(true, Ordering::SeqCst);
                }
                Err(e) => self.set_error(&key, e.to_string()),
            }
        }
        for (vidpid, name) in ids::NZXT_BOARD_RGB_IDS {
            for dev in find_all(&[*vidpid]) {
                let key = locate(&dev).key();
                if self.boards.lock().contains_key(&key) {
                    continue;
                }
                match NzxtRgb::open(&dev, &format!("{name} RGB")) {
                    Ok(b) => {
                        self.boards.lock().insert(key.clone(), Arc::new(b));
                        self.clear_error(&key);
                        self.light_dirty.store(true, Ordering::SeqCst);
                    }
                    Err(e) => self.set_error(&key, e.to_string()),
                }
            }
        }
        for dev in find_all(&[ids::THERMALRIGHT_LED_ID]) {
            let key = locate(&dev).key();
            if self.coolers.lock().contains_key(&key) || self.cooler_rejected.lock().contains(&key) {
                continue;
            }
            let mut cooler = match tr::ThermalrightLed::open(&dev) {
                Ok(c) => c,
                Err(e) => {
                    self.set_error(&key, format!("Thermalright LED: {e}"));
                    continue;
                }
            };
            let forced = tr::spec_for(&self.cfg(), &key).s_or("model", "auto").to_string();
            cooler.identify(&forced);
            if cooler.model.is_none() {
                self.set_error(
                    &key,
                    format!(
                        "Thermalright LED device (model byte {}) isn't supported yet; only the MC-3 Digital is. \
                         Set thermalright.<id>.model to \"mc3\" to force it.",
                        cooler.pm.map(|p| p.to_string()).unwrap_or_else(|| "None".into())
                    ),
                );
                self.cooler_rejected.lock().insert(key); // don't ask it again on every scan
                cooler.close();
                continue;
            }
            self.coolers.lock().insert(key.clone(), Arc::new(cooler));
            self.clear_error(&key);
            let k = key.clone();
            self.spawn(&format!("cooler-{key}"), move |s| s.cooler_worker(&k));
        }
        for (vidpid, name) in ids::DESKTOP_MODE_IDS {
            if !find_all(&[*vidpid]).is_empty() {
                self.set_error(
                    &format!("desktop:({}, {})", vidpid.0, vidpid.1),
                    format!("{name}: panel is in desktop (virtual monitor) mode; switch it back to L-Connect mode by power-cycling."),
                );
            }
        }
    }

    fn drop_panel(&self, key: &str, err: &dyn std::fmt::Display) {
        if let Some(p) = self.panels.lock().remove(key) {
            log::warn!("{} lost: {err}", p.model.name);
            self.set_error(key, format!("{}: {err}", p.model.name));
            p.close();
        }
    }

    pub fn device_list(&self) -> Vec<Value> {
        let cfg = self.cfg();
        let names = cfg.get("names").cloned().unwrap_or(Value::Null);
        let display = |id: &str, fallback: &str| -> String { names.s_or(id, fallback).to_string() };
        let cooling = self.cooling_state.lock().clone();
        let mut out = Vec::new();
        if let Some(w) = self.wireless.lock().clone() {
            for d in w.snapshot() {
                let mut info = d.to_json();
                let id = d.id();
                let name = info["name"].as_str().unwrap_or("").to_string();
                info["type"] = json!("wireless");
                info["display"] = json!(display(&id, &name));
                info["cooling"] = cooling.get(&id).cloned().unwrap_or(Value::Null);
                out.push(info);
            }
        }
        for (key, p) in self.panels.lock().iter() {
            let mut info = json!({
                "id": key, "type": "lcd", "name": p.model.name, "display": display(key, p.model.name),
                "width": p.model.width, "height": p.model.height, "rotation": p.model.default_rotation,
                "firmware": p.firmware(), "is_aio": p.is_aio(),
                "fps": (self.screen_frames.lock().get(key).copied().unwrap_or(0.0) * 10.0).round() / 10.0,
            });
            if p.is_aio() {
                let t = p.cached_telemetry();
                info["wireless_mode"] = json!(p.wireless_mode.load(Ordering::SeqCst));
                info["coolant_temp"] = json!(t.as_ref().map(|t| t.coolant_temp));
                info["pump_rpm"] = json!(t.as_ref().map(|t| t.pump_rpm));
                info["fan_rpm"] = json!(t.as_ref().map(|t| t.fan_rpm.to_vec()));
                info["zones"] = json!([24]);
                info["cooling"] = cooling.get(key).cloned().unwrap_or(Value::Null);
            }
            out.push(info);
        }
        for (key, c) in self.coolers.lock().iter() {
            let name = c.name();
            out.push(json!({
                "id": key, "type": "thermalright", "name": name, "display": display(key, &name),
                "model": c.model.map(|m| m.key), "pm": c.pm, "sub": c.sub, "identified": c.source,
            }));
        }
        for (key, r) in self.rings.lock().iter() {
            out.push(json!({"id": key, "type": "ledring", "name": r.name, "display": display(key, &r.name), "zones": [r.led_count]}));
        }
        for (key, b) in self.boards.lock().iter() {
            let zones = b.zones();
            let zone_info: Vec<Value> = zones
                .iter()
                .enumerate()
                .map(|(i, &n)| json!({"name": NzxtRgb::zone_name(i), "leds": n, "min": 0, "max": nzxt::MAX_LEDS, "resizable": true}))
                .collect();
            let parts: Vec<String> = (0..zones.len()).map(zone_part).collect();
            out.push(json!({
                "id": key, "type": "nzxt", "name": b.name, "display": display(key, &b.name),
                "zones": zones, "zone_info": zone_info, "parts": parts,
            }));
        }
        if config::truthy(cfg.get("openrgb").and_then(|o| o.get("enabled")).or(Some(&json!(true)))) {
            let selectors = config::openrgb_selectors(&cfg);
            for mut d in self.bridge().devices() {
                let id = d.s("id").unwrap_or("").to_string();
                let label = d.s("label").filter(|s| !s.is_empty()).or(d.s("name")).unwrap_or("").to_string();
                let controlled = is_selected(&d, &selectors);
                let owned = is_lconnect_owned(d.s("name").unwrap_or(""));
                d["type"] = json!("openrgb");
                d["display"] = json!(display(&id, &label));
                d["controlled"] = json!(controlled);
                d["owned_by_lconnect"] = json!(owned);
                out.push(d);
            }
        }
        out
    }

    // ------------------------------------------------------------------
    // cooling

    fn read_metric(&self, name: &str) -> Option<f64> {
        let v = self.sensors().read(name);
        let mut sm = self.smoothed.lock();
        let Some(v) = v else {
            sm.remove(name);
            return None;
        };
        // rise fast, fall slowly: avoids fans hunting on short load spikes
        let s = match sm.get(name) {
            None => v,
            Some(&prev) => prev + if v > prev { 0.6 } else { 0.15 } * (v - prev),
        };
        sm.insert(name.to_string(), s);
        Some(s)
    }

    fn target_pct(&self, spec: &Value, curves: &Value) -> Option<f64> {
        match spec.s_or("mode", "curve") {
            "hardware" => None,
            "fixed" => Some(spec.f_or("percent", 50.0)),
            _ => {
                let curve = curves.get(spec.s("curve").unwrap_or("")).filter(|c| config::truthy(Some(c)));
                let Some(curve) = curve else { return Some(100.0) };
                let sensor = spec.s("sensor").filter(|s| !s.is_empty()).unwrap_or_else(|| curve.s_or("sensor", "cpu_temp")).to_string();
                match self.read_metric(&sensor) {
                    None => Some(100.0), // fail safe
                    Some(t) => Some(config::interpolate(&config::curve_points(curve), t)),
                }
            }
        }
    }

    pub fn control_tick(&self) {
        let cfg = self.cfg();
        let curves = cfg.get("curves").cloned().unwrap_or(Value::Null);
        let mut coolant: Option<f64> = None;
        let mut wireless_aio = false;
        let wireless = self.wireless.lock().clone();
        if let Some(w) = &wireless {
            if let Err(e) = w.send_clock_sync() {
                log::debug!("clock sync not sent: {e}");
            }
            let overrides: BTreeMap<String, usize> = cfg
                .get("wireless_fans")
                .and_then(|v| v.as_object())
                .map(|m| m.iter().filter_map(|(k, v)| config::num(v).map(|n| (k.clone(), n as usize))).collect())
                .unwrap_or_default();
            *w.fan_overrides.lock() = overrides;
            for d in w.snapshot() {
                if d.is_aio() {
                    wireless_aio = true;
                    if let Some(c) = d.coolant_temp.filter(|c| *c != 0) {
                        coolant = Some(c as f64);
                    }
                }
            }
        }
        let panels: Vec<(String, Arc<LcdPanel>)> = self.panels.lock().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (_, p) in &panels {
            if p.is_aio() {
                p.wireless_mode.store(wireless_aio, Ordering::SeqCst);
                if !wireless_aio {
                    if let Some(t) = p.telemetry(Duration::from_secs(2)) {
                        if t.coolant_temp != 0 {
                            coolant = Some(t.coolant_temp as f64);
                        }
                    }
                }
            }
        }
        let sensors = self.sensors();
        {
            let mut extra = sensors.extra.lock();
            match coolant {
                Some(c) => extra.insert("coolant_temp".into(), c),
                None => extra.remove("coolant_temp"),
            };
        }
        let mut snap = sensors.snapshot(Some(&[
            "cpu_temp", "gpu_temp", "cpu_load", "gpu_load", "ram_used", "cpu_freq", "coolant_temp", "mem_temp", "mem_speed", "mem_used_gb",
        ]));
        let get = |k: &str| snap.get(k).copied().flatten();
        let mut pump_rpm: Option<f64> = None;

        if let Some(w) = &wireless {
            for d in w.snapshot() {
                let id = d.id();
                let spec = config::cooling_for(&cfg, &id);
                let pct = self.target_pct(&spec, &curves);
                let mut state = Map::new();
                state.insert("fan_pct".into(), json!(pct));
                let res = (|| -> anyhow::Result<()> {
                    if d.is_aio() {
                        let pump = config::pump_for(&cfg, &id);
                        let pump_pct = self.target_pct(&pump, &curves);
                        state.insert("pump_pct".into(), json!(pump_pct));
                        let (lo, hi) = d.info().pump_rpm.unwrap_or((1600, 2500));
                        let rpm = lo as f64 + pump_pct.unwrap_or(80.0) / 100.0 * (hi as f64 - lo as f64);
                        if pump_pct.is_some() || pct.is_some() {
                            let inputs = AioInputs { cpu_temp: get("cpu_temp"), cpu_load: get("cpu_load"), gpu_temp: get("gpu_temp"), gpu_load: get("gpu_load") };
                            w.set_aio_params(&id, &build_aio_params(rpm as i64, d.kind, inputs, 100, 0, 0))?;
                        }
                        pump_rpm = d.pump_rpm().map(|r| r as f64);
                    }
                    if let Some(pct) = pct {
                        let duty = pct_to_pwm(pct);
                        let mut pwm = [duty; 4];
                        if d.is_aio() {
                            pwm[3] = 128;
                        }
                        let sent = w.set_fan_pwm(&id, &pwm)?;
                        state.insert("pwm".into(), json!(sent.to_vec()));
                    }
                    Ok(())
                })();
                if let Err(e) = res {
                    self.set_error(&id, e.to_string());
                }
                self.cooling_state.lock().insert(id, Value::Object(state));
            }
        }

        for (key, p) in &panels {
            if !p.is_aio() || p.wireless_mode.load(Ordering::SeqCst) {
                continue;
            }
            let fan_pct = self.target_pct(&config::cooling_for(&cfg, key), &curves);
            let pump_pct = self.target_pct(&config::pump_for(&cfg, key), &curves);
            if fan_pct.is_none() && pump_pct.is_none() {
                continue; // leave the pump head on its own (motherboard PWM) control
            }
            let duty = pct_to_pwm(fan_pct.unwrap_or(60.0)) as u8;
            match p.set_cooling(pump_pct.unwrap_or(80.0), [duty; 3]) {
                Ok(_) => {
                    if let Some(t) = p.cached_telemetry() {
                        pump_rpm = Some(t.pump_rpm as f64);
                    }
                }
                Err(e) => self.drop_panel(key, &e),
            }
            self.cooling_state.lock().insert(key.clone(), json!({"fan_pct": fan_pct, "pump_pct": pump_pct}));
        }
        if let Some(r) = pump_rpm.filter(|r| *r != 0.0) {
            snap.insert("pump_rpm".into(), Some(r));
        }
        *self.values.lock() = snap;
    }

    // ------------------------------------------------------------------
    // lighting

    fn lighting_targets(&self, cfg: &Value) -> Vec<Target> {
        let mut out = Vec::new();
        let light = cfg.get("lighting").cloned().unwrap_or(Value::Null);
        let spec_of = |id: &str| config::lighting_for(cfg, id).unwrap_or(Value::Null);
        if let Some(w) = self.wireless.lock().clone() {
            for d in w.snapshot() {
                if d.led_count() > 0 {
                    out.push(Target { kind: "wireless", id: d.id(), zones: d.zone_led_counts(), spec: spec_of(&d.id()), cl: d.cl_layout(), rows: vec![] });
                }
            }
        }
        for (key, p) in self.panels.lock().iter() {
            if p.is_aio() && !p.wireless_mode.load(Ordering::SeqCst) {
                out.push(Target { kind: "h2ring", id: key.clone(), zones: vec![24], spec: spec_of(key), cl: None, rows: vec![] });
            }
        }
        for (key, r) in self.rings.lock().iter() {
            out.push(Target { kind: "ledring", id: key.clone(), zones: vec![r.led_count], spec: spec_of(key), cl: None, rows: vec![] });
        }
        let sizes = cfg.get("zone_sizes").cloned().unwrap_or(Value::Null);
        for (key, b) in self.boards.lock().iter() {
            // LED counts are the user's: the chip can't detect plain ARGB strips
            let want: Vec<usize> = (0..nzxt::CHANNELS)
                .map(|i| sizes.get(key).and_then(|z| z.get(i.to_string())).and_then(config::num).map(|n| n.max(0.0) as usize).unwrap_or(0))
                .collect();
            b.set_zones(&want);
            let rows: Vec<usize> = (0..nzxt::CHANNELS)
                .map(|i| cfg.get("zone_rows").and_then(|z| z.get(key)).and_then(|z| z.get(i.to_string())).and_then(config::num).map(|n| n.max(0.0) as usize).unwrap_or(0))
                .collect();
            out.push(Target { kind: "nzxt", id: key.clone(), zones: b.zones(), spec: spec_of(key), cl: None, rows });
        }
        let o = cfg.get("openrgb").cloned().unwrap_or(Value::Null);
        if config::truthy(o.get("enabled").or(Some(&json!(true)))) {
            let follow = config::truthy(o.get("follow_global").or(Some(&json!(true))));
            let selectors = config::openrgb_selectors(cfg);
            self.apply_zone_sizes(cfg, &selectors);
            for d in self.bridge().devices() {
                if !is_selected(&d, &selectors) {
                    continue; // only devices the user picked
                }
                let id = d.s("id").unwrap_or("").to_string();
                let own = light.get(&id).filter(|v| config::truthy(Some(v)));
                let spec = own.or_else(|| if follow { light.get("*").filter(|v| config::truthy(Some(v))) } else { None });
                let zones = d.get("zones").and_then(|z| z.as_array()).map(|a| a.iter().filter_map(|n| n.as_u64()).map(|n| n as usize).collect()).unwrap_or_default();
                out.push(Target { kind: "openrgb", id, zones, spec: spec.cloned().unwrap_or(Value::Null), cl: None, rows: vec![] });
            }
        }
        out.retain(|t| config::truthy(Some(&t.spec)) && t.spec.s("effect") != Some("none"));
        out
    }

    /// Send OpenRGB the LED counts set for resizable zones (motherboard ARGB headers),
    /// `zone_sizes = {"openrgb:<device>": {"<zone index>": <leds>}}`, for the
    /// devices LConnect controls. OpenRGB can forget them when it restarts.
    fn apply_zone_sizes(&self, cfg: &Value, selectors: &[String]) {
        let Some(sizes) = cfg.get("zone_sizes").and_then(|z| z.as_object()).filter(|z| !z.is_empty()) else { return };
        let bridge = self.bridge();
        for d in bridge.devices() {
            let id = d.s("id").unwrap_or("").to_string();
            let Some(want) = sizes.get(&id).and_then(|w| w.as_object()) else { continue };
            if !is_selected(&d, selectors) {
                continue;
            }
            let zones = d.get("zone_info").and_then(|z| z.as_array()).cloned().unwrap_or_default();
            for (k, v) in want {
                let (Ok(zi), Some(n)) = (k.parse::<usize>(), config::num(v)) else { continue };
                let Some(z) = zones.get(zi) else { continue };
                if z.b("resizable") && z.get("leds").and_then(|l| l.as_u64()) != Some(n.max(0.0) as u64) {
                    if let Err(e) = bridge.resize_zone(&id, zi, n.max(0.0) as usize) {
                        self.set_error(&id, e);
                    }
                }
            }
        }
    }

    fn lighting_loop(self: &Arc<Self>) {
        let mut last_static: Option<Instant> = None;
        let mut targets: Vec<Target> = Vec::new();
        let start = Instant::now();
        let frame = Duration::from_secs_f64(1.0 / STREAM_FPS);
        while !self.stopped() {
            // Check again every second while a wireless upload hasn't shown up on its device.
            let recheck = if self.light_confirm.lock().values().any(|c| !c.0 && c.1 < 5) { Duration::from_secs(1) } else { Duration::from_secs(5) };
            let force = self.light_dirty.load(Ordering::SeqCst) || targets.is_empty() || last_static.map(|t| t.elapsed() > recheck).unwrap_or(true);
            if force {
                self.light_dirty.store(false, Ordering::SeqCst);
                let cfg = self.cfg();
                targets = self.lighting_targets(&cfg);
                self.apply_hardware_lighting(&targets);
                last_static = Some(Instant::now());
            }
            let t = start.elapsed().as_secs_f64();
            for tg in &targets {
                if tg.kind != "ledring" && tg.kind != "openrgb" && tg.kind != "nzxt" {
                    continue;
                }
                let synced = self.sync_live(&tg.id);
                if synced.is_none() && !effects::spec_animated(&tg.spec) && !force {
                    continue;
                }
                let colors = match synced {
                    Some(c) => c,
                    None if tg.kind == "ledring" => effects::frame(&tg.spec, t, &tg.zones),
                    None => effects::zoned_frame_rows(&tg.spec, t, &tg.zones, &tg.rows),
                };
                if tg.kind == "openrgb" {
                    self.bridge().show(&tg.id, &colors);
                } else if tg.kind == "nzxt" {
                    let board = self.boards.lock().get(&tg.id).cloned();
                    if let Some(b) = board {
                        let live = effects::spec_animated(&tg.spec) || self.sync_live(&tg.id).is_some();
                        if let Err(e) = b.show(&colors, force, live) {
                            self.set_error(&tg.id, e.to_string());
                            b.close();
                            self.boards.lock().remove(&tg.id);
                        }
                    }
                } else {
                    let ring = self.rings.lock().get(&tg.id).cloned();
                    if let Some(r) = ring {
                        if let Err(e) = r.show(&colors) {
                            self.set_error(&tg.id, e.to_string());
                            self.rings.lock().remove(&tg.id);
                        }
                    }
                }
            }
            // Nothing animated: the static colours are already on the devices, so wake
            // less often (keeps the idle CPU near zero).
            let streaming = targets.iter().any(|tg| matches!(tg.kind, "ledring" | "openrgb" | "nzxt") && (effects::spec_animated(&tg.spec) || self.sync_live(&tg.id).is_some()));
            if self.wait(if streaming { frame } else { Duration::from_millis(200) }) {
                break;
            }
        }
    }

    /// RF uploads get lost now and then. Until the device reports the effect we sent,
    /// send it again every 2 s (5 times at most); once it has, only a change on the
    /// device (a power cycle) sends it again.
    fn upload_needs_resend(&self, id: &str, dev: &WirelessDevice, sent: [u8; 4], at: Instant) -> bool {
        let mut c = self.light_confirm.lock();
        let entry = c.entry(id.to_string()).or_insert((false, 0, String::new()));
        // only trust a report made after the upload; one that still shows motherboard RGB
        // sync on counts as not taken, so the next try switches sync off again
        if dev.last_seen < at + Duration::from_millis(300) {
            return false;
        }
        if dev.effect_index == sent && !dev.mb_sync {
            if !entry.0 {
                log::debug!("{id} shows the uploaded effect after {} resend(s)", entry.1);
            }
            entry.0 = true;
            entry.1 = 0;
            return false;
        }
        if entry.0 {
            if at.elapsed() > Duration::from_secs(3) {
                log::info!("{id} lost its effect (power cycle?); re-uploading");
                entry.0 = false;
                entry.1 = 0;
                return true;
            }
            return false;
        }
        if entry.1 >= 5 {
            return false;
        }
        if at.elapsed() > Duration::from_secs(2) {
            entry.1 += 1;
            log::info!("{id} hasn't taken the new effect yet; sending it again ({}/5)", entry.1);
            return true;
        }
        false
    }

    /// Device sequencing: the devices in the sync order, each with its frames.
    fn sync_frames(&self, targets: &[Target]) -> BTreeMap<String, (Vec<Vec<Rgb>>, i64, String)> {
        let cfg = self.cfg();
        let Some(sync) = cfg.get("sync").filter(|s| config::truthy(s.get("enabled"))) else {
            *self.sync_cache.lock() = None;
            return BTreeMap::new();
        };
        let ids = |k: &str| -> Vec<String> { sync.get(k).and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default() };
        let skip = ids("skip");
        let order: Vec<String> = ids("order").into_iter().filter(|id| !skip.contains(id)).collect();
        use crate::lcfx::SyncDev;
        let devs: Vec<(String, SyncDev)> = order
            .iter()
            .filter_map(|id| {
                if let Some(aio) = id.strip_suffix("#pump") {
                    let tg = targets.iter().find(|t| t.id == aio && t.kind == "wireless")?;
                    return tg.cl.filter(|l| l.pump).map(|_| (id.clone(), SyncDev::PumpOf(aio.to_string())));
                }
                let tg = targets.iter().find(|t| &t.id == id)?;
                let dev = match tg.kind {
                    "wireless" => SyncDev::Cl(tg.cl.filter(|l| l.led_count() == tg.zones.iter().sum::<usize>())?),
                    "openrgb" | "ledring" => SyncDev::Strip(tg.zones.iter().map(|&n| (n, 0)).collect()),
                    "nzxt" => SyncDev::Strip(tg.zones.iter().enumerate().map(|(i, &n)| (n, tg.rows.get(i).copied().unwrap_or(0))).collect()),
                    _ => return None,
                };
                Some((id.clone(), dev))
            })
            .collect();
        let key = spec_key(&json!([sync, devs.iter().map(|d| (d.0.clone(), format!("{:?}", d.1))).collect::<Vec<_>>()]));
        let mut cache = self.sync_cache.lock();
        if cache.as_ref().map(|c| c.0 != key).unwrap_or(true) {
            *cache = Some((key.clone(), crate::lcfx::sync_plan(sync, &devs)));
        }
        cache.as_ref().unwrap().1.iter().map(|(id, f, h)| (id.clone(), (f.clone(), *h as i64, format!("sync:{key}")))).collect()
    }

    /// A streamed device's colours now, when it runs the device-order effect.
    fn sync_live(&self, id: &str) -> Option<Vec<Rgb>> {
        let cache = self.sync_cache.lock();
        let (_, frames, h) = cache.as_ref()?.1.iter().find(|d| d.0 == id)?;
        let (ticks, at) = *self.sync_clock.lock();
        let now = ticks.wrapping_add((at.elapsed().as_nanos() / 625_000) as u64);
        frames.get(crate::lcfx::sync_index(now, *h, frames.len())).cloned()
    }

    /// Read the dongle's RGB clock for the streamed devices on the sync line. Only
    /// when no upload is under way or waiting to be confirmed, and at most every 30 s:
    /// the query goes through the same dongle, and sent between uploads it made
    /// devices miss their new effect and take it only on a later resend.
    fn refresh_sync_clock(&self, synced: &BTreeMap<String, (Vec<Vec<Rgb>>, i64, String)>, uploaded: bool) {
        if synced.is_empty() || uploaded {
            return;
        }
        let pending = self.light_confirm.lock().iter().any(|(id, c)| synced.contains_key(id) && !c.0);
        let due = self.sync_clock_read.lock().map(|t| t.elapsed() > Duration::from_secs(30)).unwrap_or(true);
        if pending || !due {
            return;
        }
        if let Some(w) = self.wireless.lock().clone() {
            *self.sync_clock_read.lock() = Some(Instant::now());
            if let Ok(Some((ticks, at))) = w.read_rgb_clock() {
                *self.sync_clock.lock() = (ticks as u64, at);
            }
        }
    }

    fn apply_hardware_lighting(&self, targets: &[Target]) {
        let wireless = self.wireless.lock().clone();
        let synced = self.sync_frames(targets);
        let mut uploaded = false;
        for tg in targets {
            if tg.kind != "wireless" && tg.kind != "h2ring" {
                continue;
            }
            let plan = synced.get(&tg.id);
            let key = match plan {
                Some(p) => p.2.clone(),
                None => spec_key(&json!([tg.spec, tg.zones])),
            };
            if tg.kind == "wireless" && self.applied_light.lock().get(&tg.id) == Some(&key) {
                if let Some(w) = &wireless {
                    if let (Some(dev), Some((sent, at))) = (w.get(&tg.id), w.uploaded_effect(&tg.id)) {
                        if self.upload_needs_resend(&tg.id, &dev, sent, at) {
                            self.applied_light.lock().remove(&tg.id);
                        }
                    }
                }
            }
            if self.applied_light.lock().get(&tg.id) == Some(&key) {
                continue;
            }
            // `interval` is in hundredths of an RF tick (160 per millisecond)
            let (mut frames, mut interval) = match tg.cl {
                _ if plan.is_some() => {
                    let p = plan.unwrap();
                    (p.0.clone(), p.1)
                }
                Some(layout) if layout.led_count() == tg.zones.iter().sum::<usize>() => match crate::lcfx::render(&tg.spec, layout) {
                    Some((f, h)) => (f, h as i64),
                    None => {
                        let (f, ms) = effects::cl_loop_frames(&tg.spec, layout, 90);
                        (f, ms * 160)
                    }
                },
                // the USB-mode pump ring: L-Connect's pump effects too
                _ if tg.kind == "h2ring" => match crate::lcfx::pump_animation(&tg.spec) {
                    Some((f, h)) => (f, h as i64),
                    None => {
                        let (f, ms) = effects::loop_frames(&tg.spec, &tg.zones, 90);
                        (f, ms * 160)
                    }
                },
                _ => {
                    let (f, ms) = effects::loop_frames(&tg.spec, &tg.zones, 90);
                    (f, ms * 160)
                }
            };
            let res: anyhow::Result<()> = (|| {
                if tg.kind == "wireless" {
                    let Some(w) = &wireless else { return Ok(()) };
                    let mut last = Ok(());
                    for _ in 0..3 {
                        last = w.upload_rgb(&tg.id, &frames, interval);
                        match &last {
                            Err(e) if e.to_string().contains("too large") => {
                                // too big: halve the frame count
                                let half: Vec<Vec<Rgb>> = frames.iter().step_by(2).cloned().collect();
                                frames = if half.is_empty() { frames[..1.min(frames.len())].to_vec() } else { half };
                                interval *= 2;
                            }
                            _ => break,
                        }
                    }
                    last
                } else {
                    let panel = self.panels.lock().get(&tg.id).cloned();
                    if let Some(p) = panel {
                        let ticks = ((interval as f64 / 100.0).round() as i64).clamp(1, 255) as u8;
                        p.set_ring(&frames, ticks)?;
                    }
                    Ok(())
                }
            })();
            uploaded = true;
            match res {
                Ok(()) => {
                    if tg.kind == "wireless" {
                        let mut c = self.light_confirm.lock();
                        // a resend of the same effect keeps its count; a new effect starts at 0
                        let tries = c.get(&tg.id).filter(|e| e.2 == key).map(|e| e.1).unwrap_or(0);
                        c.insert(tg.id.clone(), (false, tries, key.clone()));
                    }
                    self.applied_light.lock().insert(tg.id.clone(), key);
                    self.clear_error(&format!("light:{}", tg.id));
                }
                Err(e) => {
                    self.set_error(&format!("light:{}", tg.id), e.to_string());
                    log::warn!("Lighting {} failed: {e}", tg.id);
                }
            }
        }
        self.refresh_sync_clock(&synced, uploaded);
    }

    // ------------------------------------------------------------------
    // Thermalright LED devices (MC-3 Digital RAM cooler)

    fn cooler_worker(self: &Arc<Self>, key: &str) {
        let mut renderer = tr::ColorRenderer::default();
        let start = Instant::now();
        let groups = tr::mc3_groups().len();
        while !self.stopped() {
            let Some(cooler) = self.coolers.lock().get(key).cloned() else { return };
            let t0 = Instant::now();
            let t = start.elapsed().as_secs_f64();
            let cfg = self.cfg();
            let spec = tr::spec_for(&cfg, key);
            let light = cfg.get("lighting").cloned().unwrap_or(Value::Null);
            let global = light.get(key).filter(|v| config::truthy(Some(v))).or_else(|| light.get("*")).cloned();
            let values = present(&self.values.lock());
            let sync: Option<Vec<Rgb>> = if spec.s("mode") == Some("sync") {
                match &global {
                    Some(g) if config::truthy(Some(g)) && !matches!(g.s("effect"), None | Some("none")) => Some(effects::frame(g, t, &[groups])),
                    _ => Some(vec![(255, 255, 255); groups]),
                }
            } else {
                None
            };
            let mask = tr::display_mask(tr::display_source(&spec, t), &values, spec.s_or("unit", "C"));
            let colors = renderer.group_colors(&spec, t, &values, groups, sync.as_deref());
            match cooler.show(&tr::compose(&mask, &colors), Duration::from_secs(2)) {
                Ok(_) => self.clear_error(&format!("cooler:{key}")),
                Err(e) => {
                    log::warn!("Thermalright {key} lost: {e}");
                    self.set_error(key, format!("{}: {e}", cooler.name()));
                    self.coolers.lock().remove(key);
                    cooler.close();
                    return;
                }
            }
            if self.wait(Duration::from_millis(50).saturating_sub(t0.elapsed())) {
                return;
            }
        }
    }

    // ------------------------------------------------------------------
    // screens

    fn screen_worker(self: &Arc<Self>, key: &str) {
        let mut source: Option<Box<dyn render::Source>> = None;
        let mut applied: Option<String> = None;
        let mut brightness: Option<Value> = None;
        let mut frames = 0u32;
        let mut window = Instant::now();
        while !self.stopped() {
            let Some(panel) = self.panels.lock().get(key).cloned() else { break };
            let spec = config::screen_for(&self.cfg(), key);
            let rotation = spec.get("rotation").and_then(config::num).map(|r| r as i64).unwrap_or(panel.model.default_rotation as i64);
            let size = render::logical_size((panel.model.width, panel.model.height), rotation);
            let sig = spec_key(&json!([spec, rotation]));
            let step = (|| -> anyhow::Result<f64> {
                if applied.as_deref() != Some(sig.as_str()) {
                    if let Some(mut s) = source.take() {
                        s.close();
                    }
                    applied = Some(sig.clone());
                    source = Some(render::make_source(&spec, size)?);
                    self.clear_error(&format!("screen:{key}"));
                }
                let b = spec.get("brightness").cloned().unwrap_or(Value::Null);
                if brightness.as_ref() != Some(&b) {
                    panel.set_brightness(config::num(&b).unwrap_or(80.0) as i64)?;
                    brightness = Some(b);
                }
                let t0 = Instant::now();
                let values = self.values.lock().clone();
                let (img, delay) = source.as_mut().expect("source").next(&values)?;
                panel.push_image(&render::to_native(img, rotation))?;
                frames += 1;
                if window.elapsed() >= Duration::from_secs(2) {
                    self.screen_frames.lock().insert(key.to_string(), frames as f64 / window.elapsed().as_secs_f64());
                    frames = 0;
                    window = Instant::now();
                }
                Ok((delay - t0.elapsed().as_secs_f64()).max(0.0))
            })();
            match step {
                Ok(wait) => {
                    if self.wait(Duration::from_secs_f64(wait)) {
                        break;
                    }
                }
                Err(e) if e.downcast_ref::<crate::usbio::UsbError>().is_some() => {
                    self.drop_panel(key, &e);
                    break;
                }
                Err(e) => {
                    // bad file, ffmpeg missing...
                    self.set_error(&format!("screen:{key}"), e.to_string());
                    log::warn!("Screen {key}: {e}");
                    if let Some(mut s) = source.take() {
                        s.close();
                    }
                    let what = if e.to_string().contains("ffmpeg") { "Needs ffmpeg" } else { "Media error" };
                    source = Some(Box::new(render::StaticSource(render::render_text(size, &json!({"text": what, "accent": "#ff5050"})))));
                    applied = Some(sig);
                    if self.wait(Duration::from_secs(2)) {
                        break;
                    }
                }
            }
        }
        if let Some(mut s) = source {
            s.close();
        }
    }

    // ------------------------------------------------------------------
    // IPC

    pub fn handle(&self, req: &Value) -> Value {
        let cmd = req.s("cmd").unwrap_or("");
        match cmd {
            "ping" => json!({"ok": true}),
            "status" => {
                let w = self.wireless.lock().clone();
                let bridge = self.bridge();
                json!({
                    "ok": true,
                    "devices": self.device_list(),
                    "values": *self.values.lock(),
                    "errors": *self.errors.lock(),
                    "sensor_problems": crate::sensors::problems(),
                    "openrgb": {
                        "connected": bridge.connected(),
                        "error": bridge.error(),
                        "selectors": config::openrgb_selectors(&self.cfg()),
                    },
                    "wireless": {
                        "present": w.is_some(),
                        "master": w.as_ref().map(|w| mac_str(&w.master_mac())),
                        "channel": w.as_ref().map(|w| w.channel()),
                        "unbound": w.as_ref().map(|w| w.others().iter().map(|d| d.to_json()).collect::<Vec<_>>()).unwrap_or_default(),
                    },
                })
            }
            "get_config" => json!({"ok": true, "config": self.cfg()}),
            "set_config" => match req.get("config") {
                Some(c) if c.is_object() => {
                    self.set_config(c.clone(), true);
                    json!({"ok": true})
                }
                _ => json!({"ok": false, "error": "set_config needs a config object"}),
            },
            "sensors" => json!({"ok": true, "sources": available_sources(), "values": self.sensors().snapshot(None)}),
            "reapply_lighting" => {
                self.applied_light.lock().clear();
                self.light_dirty.store(true, Ordering::SeqCst);
                json!({"ok": true})
            }
            other => json!({"ok": false, "error": format!("unknown command '{other}'")}),
        }
    }
}

/// Render what a screen spec would show right now (for previews and tests).
pub fn preview(spec: &Value, size: (u32, u32), values: &layout::Values) -> anyhow::Result<image::RgbImage> {
    Ok(render::make_source(spec, size)?.next(values)?.0)
}
