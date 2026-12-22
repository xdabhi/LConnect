//! Command line interface: `lconnect <command>`.  Same commands, options and
//! output as the Python CLI.

use clap::{Parser, Subcommand};
use lconnect::config::{self, child, Get};
use lconnect::devices::thermalright as tr;
use lconnect::effects::EFFECTS;
use lconnect::ipc::{IpcClient, IpcError};
use lconnect::render::MODES;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "lconnect", version, about = "Lian Li fan, AIO LCD, screen and RGB control for Linux and Windows")]
struct Cli {
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    command: Option<Cmd>,
}

fn effect_names() -> Vec<&'static str> {
    let mut v: Vec<&str> = EFFECTS.iter().map(|e| e.0).collect();
    v.sort();
    v.push("none");
    v.push("same");
    v
}

fn mode_names() -> Vec<&'static str> {
    let mut v: Vec<&str> = MODES.iter().map(|m| m.0).collect();
    v.sort();
    v
}

#[derive(Subcommand)]
enum Cmd {
    /// run the background service
    Daemon {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// open the control panel
    Gui,
    /// show devices and sensors
    Status {
        #[arg(long)]
        json: bool,
    },
    /// set fan (or --pump) speed: percent, curve name or 'hardware'
    Fan {
        /// device id/name or 'all'
        target: String,
        value: String,
        /// set the AIO pump instead of the fans
        #[arg(long)]
        pump: bool,
        /// temperature for this group's curve: cpu_temp, gpu_temp, coolant_temp, an hwmon: source, or 'curve'
        #[arg(long)]
        sensor: Option<String>,
    },
    /// set an RGB effect
    Light {
        /// device id/name or 'all'
        target: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(effect_names()))]
        effect: String,
        /// #rrggbb, repeatable
        #[arg(short, long = "color")]
        color: Vec<String>,
        #[arg(short, long, default_value_t = 50)]
        speed: i64,
        #[arg(short, long, default_value_t = 100)]
        brightness: i64,
        #[arg(short, long, default_value = "cw", value_parser = ["cw", "ccw"])]
        direction: String,
        /// CL fans and HydroShift II: light only the hub, the outer ring or the pump ring.
        /// OpenRGB devices: one zone, by number (zone:2) or name ("ARGB 1"); see `lconnect zones`.
        /// ('same' as the effect puts that part back on the whole-device effect)
        #[arg(short, long, default_value = "all")]
        part: String,
    },
    /// list the zones (motherboard headers) of OpenRGB devices and NZXT boards, with their LED counts
    Zones {
        /// device id/name (default: all of them)
        target: Option<String>,
    },
    /// set how many LEDs hang off a motherboard ARGB header (an OpenRGB zone or an NZXT board channel)
    ZoneSize {
        /// device id/name, as `lconnect zones` lists it
        target: String,
        /// zone number or name, as `lconnect zones` lists it
        zone: String,
        /// LED count ('auto' leaves it to OpenRGB)
        leds: String,
    },
    /// choose what an LCD shows
    Screen {
        /// device id/name or 'all'
        target: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(mode_names()))]
        mode: String,
        path: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        brightness: Option<i64>,
        #[arg(long, value_parser = ["0", "90", "180", "270"])]
        rotation: Option<String>,
        #[arg(long)]
        fps: Option<i64>,
        /// sensors mode: image, GIF or video behind the modules ('' for the solid colour)
        #[arg(long, value_name = "FILE")]
        background: Option<String>,
        /// sensors mode: darken the background by PCT percent
        #[arg(long, value_name = "PCT")]
        dim: Option<i64>,
        /// sensors mode: a preset (classic, ink_panels, top_stats, corner_clock) or a JSON file with a module list
        #[arg(long, value_name = "NAME|FILE")]
        layout: Option<String>,
        /// sensors mode: jetbrains (JetBrains Mono Nerd Font), default, or any installed font family
        #[arg(long, value_name = "NAME")]
        font: Option<String>,
    },
    /// Thermalright MC-3 Digital RAM cooler: colours and display
    #[command(alias = "ram-cooler")]
    Mc3 {
        /// device id/name or 'all'
        target: String,
        /// colour mode (sync = follow the LConnect lighting effect)
        #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(tr::MODES.iter().map(|m| m.0)))]
        mode: Option<String>,
        /// #rrggbb for monochrome / breathe
        #[arg(short, long)]
        color: Option<String>,
        #[arg(short, long)]
        brightness: Option<i64>,
        /// what the digits show
        #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(tr::DISPLAY_SOURCES))]
        show: Option<String>,
        /// rotate temp/speed/used every SECONDS (0 = off)
        #[arg(long, value_name = "SECONDS")]
        circulate: Option<i64>,
        #[arg(long, value_parser = ["C", "F", "c", "f"])]
        unit: Option<String>,
        /// force the model when the handshake can't tell
        #[arg(long, value_parser = ["auto", "mc3"])]
        model: Option<String>,
    },
    /// print the memory speed from the SMBIOS tables (root)
    MemoryInfo {
        /// also save it where the daemon looks (/run/lconnect/memory.json)
        #[arg(long, value_name = "FILE")]
        write: Option<PathBuf>,
    },
    /// start LConnect in the background when you sign in to Windows (on, off or status)
    #[cfg(windows)]
    Autostart {
        #[arg(value_parser = ["on", "off", "status"])]
        action: String,
    },
    /// print the config file path or contents
    Config {
        #[arg(value_parser = ["path", "show"])]
        action: String,
    },
    /// try four ways of sending moving frames to the NZXT board's ARGB header
    /// (quit LConnect first); watch which one moves one strip smoothly
    NzxtTest {
        /// header (channel) number, 1-6
        #[arg(long, default_value_t = 5)]
        channel: usize,
        #[arg(long, default_value_t = 96)]
        leds: usize,
        #[arg(long, default_value_t = 12)]
        strips: usize,
        /// seconds per test
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
    /// probe hardware directly (stop the daemon first)
    Diag {
        /// draw a test pattern on each LCD
        #[arg(long)]
        test_pattern: bool,
        /// how many times to ask the wireless receiver for its device list
        #[arg(long, default_value_t = 5)]
        polls: u32,
    },
}

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}

fn call(cmd: &str, args: Map<String, Value>) -> Value {
    let mut c = IpcClient::new(None, Duration::from_secs(10));
    match c.call(cmd, args) {
        Ok(v) => v,
        Err(IpcError::NotRunning(m)) => die(format!("{m}\nStart it: {}", lconnect::platform::start_hint())),
        Err(e) => die(e),
    }
}

fn resolve_targets(devices: &[Value], target: &str, types: &[&str]) -> Vec<String> {
    let typed = |d: &&Value| types.contains(&d.s("type").unwrap_or(""));
    if target == "all" || target == "*" {
        return devices.iter().filter(typed).map(|d| d.s("id").unwrap_or("").to_string()).collect();
    }
    let matches: Vec<String> = devices
        .iter()
        .filter(|d| {
            let id = d.s("id").unwrap_or("");
            id == target || id.starts_with(target) || d.s("display").unwrap_or("").to_lowercase() == target.to_lowercase()
        })
        .map(|d| d.s("id").unwrap_or("").to_string())
        .collect();
    if matches.is_empty() {
        die(format!("no device matches '{target}'; see `lconnect status`"));
    }
    matches
}

fn update_config(mutate: impl FnOnce(&mut Value, &[Value])) {
    let mut cfg = call("get_config", Map::new())["config"].take();
    let devices = call("status", Map::new())["devices"].as_array().cloned().unwrap_or_default();
    mutate(&mut cfg, &devices);
    let mut args = Map::new();
    args.insert("config".into(), cfg);
    call("set_config", args);
}

fn txt(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// JSON with Python's default separators (", " and ": ").
fn py_json(v: &Value) -> String {
    let mut out = String::new();
    let mut in_str = false;
    let mut esc = false;
    for c in serde_json::to_string(v).unwrap_or_default().chars() {
        out.push(c);
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == ',' || c == ':' {
            out.push(' ');
        }
    }
    out
}

fn cmd_status(json_out: bool) {
    let st = call("status", Map::new());
    if json_out {
        println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
        return;
    }
    let vals: Vec<String> = st["values"]
        .as_object()
        .map(|m| m.iter().filter_map(|(k, v)| v.as_f64().map(|f| format!("{k}={f:.0}"))).collect())
        .unwrap_or_default();
    println!("Sensors: {}", vals.join(", "));
    for p in st.get("sensor_problems").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()) {
        println!("  missing {p}");
    }
    let w = &st["wireless"];
    if w.b("present") {
        println!("Wireless dongle: master {} channel {}", txt(&w["master"]), txt(&w["channel"]));
        for u in w["unbound"].as_array().into_iter().flatten() {
            println!("  (not bound to this dongle) {} {}", txt(&u["name"]), txt(&u["id"]));
        }
    } else {
        println!("Wireless dongle: not found");
    }
    let o = &st["openrgb"];
    let orgb = if o.b("connected") { "connected".to_string() } else { o.s("error").filter(|s| !s.is_empty()).unwrap_or("disabled").to_string() };
    println!("OpenRGB: {orgb}");
    println!("Devices:");
    for d in st["devices"].as_array().into_iter().flatten() {
        let mut extra: Vec<String> = Vec::new();
        if let Some(r) = d["fan_rpm"].as_array().filter(|a| !a.is_empty()) {
            extra.push(format!("fans {} rpm", r.iter().map(txt).collect::<Vec<_>>().join("/")));
        }
        if config::truthy(d.get("pump_rpm")) {
            extra.push(format!("pump {} rpm", txt(&d["pump_rpm"])));
        }
        if d.b("mb_sync") {
            extra.push("motherboard RGB sync on (follows the board's ARGB, not LConnect)".to_string());
        }
        if config::truthy(d.get("coolant_temp")) {
            extra.push(format!("liquid {}°C", txt(&d["coolant_temp"])));
        }
        let kind = d.s("type").unwrap_or("");
        if kind == "lcd" {
            extra.push(format!("{}x{} {} fps", txt(&d["width"]), txt(&d["height"]), d.get("fps").map(txt).unwrap_or("0".into())));
        }
        if kind == "thermalright" {
            extra.push(format!("model byte {} ({})", txt(&d["pm"]), txt(&d["identified"])));
        }
        if kind == "openrgb" {
            extra.push(format!("type {}", d.s("type_name").unwrap_or("?")));
            extra.push(
                if d.b("controlled") {
                    "controlled"
                } else if d.b("owned_by_lconnect") {
                    "driven by LConnect directly"
                } else {
                    "not selected"
                }
                .into(),
            );
        }
        println!("  [{:8}] {:<36} {}  {}", kind, d.s("display").unwrap_or(""), d.s("id").unwrap_or(""), extra.join("  "));
    }
    for (_, e) in st["errors"].as_object().into_iter().flatten() {
        println!("  ! {}", txt(e));
    }
}

fn cmd_fan(target: String, value: String, pump: bool, sensor: Option<String>) {
    update_config(|cfg, devices| {
        let curves = cfg.get("curves").cloned().unwrap_or(Value::Null);
        for id in resolve_targets(devices, &target, &["wireless", "lcd"]) {
            let c = child(child(cfg, "cooling"), &id);
            let key = if pump { child(c, "pump") } else { c };
            let o = key.as_object_mut().unwrap();
            if value == "hardware" {
                o.insert("mode".into(), json!("hardware"));
            } else if curves.get(&value).is_some() {
                o.insert("mode".into(), json!("curve"));
                o.insert("curve".into(), json!(value));
                if let Some(s) = &sensor {
                    o.insert("sensor".into(), json!(if s == "curve" { "" } else { s.as_str() }));
                }
            } else {
                let pct: i64 = value.trim().parse().unwrap_or_else(|_| die(format!("'{value}' is not a percentage, a curve name or 'hardware'")));
                o.insert("mode".into(), json!("fixed"));
                o.insert("percent".into(), json!(pct.clamp(0, 100)));
            }
        }
    });
}

/// The zone index `zone` names on an OpenRGB device: a number, "zone:<n>" or a zone name.
fn zone_index(dev: &Value, zone: &str) -> Option<usize> {
    let zones = dev.get("zone_info").and_then(|z| z.as_array()).cloned().unwrap_or_default();
    let z = zone.trim();
    let n = z.strip_prefix("zone:").unwrap_or(z).parse::<usize>().ok();
    if let Some(i) = n.filter(|&i| i < zones.len()) {
        return Some(i);
    }
    zones.iter().position(|q| q.s("name").map(|s| s.eq_ignore_ascii_case(z)).unwrap_or(false))
}

/// Devices whose lighting is split into zones: OpenRGB devices and NZXT board RGB.
const ZONED: &[&str] = &["openrgb", "nzxt"];

fn zoned_devices(devices: &[Value], target: Option<&str>) -> Vec<Value> {
    let zoned = |d: &Value| ZONED.contains(&d.s("type").unwrap_or(""));
    let ids = match target {
        Some(t) => resolve_targets(devices, t, ZONED),
        None => devices.iter().filter(|d| zoned(d)).map(|d| d.s_or("id", "").to_string()).collect(),
    };
    devices.iter().filter(|d| zoned(d) && ids.iter().any(|i| Some(i.as_str()) == d.s("id"))).cloned().collect()
}

fn cmd_zones(target: Option<String>) {
    let st = call("status", Map::new());
    let devices = st["devices"].as_array().cloned().unwrap_or_default();
    let list = zoned_devices(&devices, target.as_deref());
    if list.is_empty() {
        println!("No devices with zones. OpenRGB devices need OpenRGB running with its SDK server, enabled in LConnect's settings.");
        return;
    }
    let sizes = call("get_config", Map::new())["config"]["zone_sizes"].clone();
    for d in list {
        let id = d.s_or("id", "");
        if d.s("type") == Some("nzxt") {
            println!("{id}  ({}, driven by LConnect)", d.s_or("name", "?"));
        } else {
            let state = if d.b("controlled") { "controlled" } else { "not selected" };
            println!("{id}  ({}, {state})", d.s_or("type_name", "?"));
        }
        for (i, z) in d.get("zone_info").and_then(|z| z.as_array()).into_iter().flatten().enumerate() {
            let leds = z.get("leds").and_then(|v| v.as_u64()).unwrap_or(0);
            let size = if z.b("resizable") {
                let set = sizes.get(id).and_then(|m| m.get(i.to_string())).and_then(|v| v.as_u64());
                let set = set.map(|n| format!(", LConnect sets {n}")).unwrap_or_default();
                format!("{leds} LEDs (settable {}-{}{set})", txt(&z["min"]), txt(&z["max"]))
            } else {
                format!("{leds} LEDs")
            };
            println!("  zone:{i}  {:<28} {size}", z.s_or("name", "?"));
        }
    }
}

fn cmd_zone_size(target: String, zone: String, leds: String) {
    update_config(|cfg, devices| {
        let list = zoned_devices(devices, Some(&target));
        let auto = leds.trim().eq_ignore_ascii_case("auto");
        let n: u64 = if auto { 0 } else { leds.trim().parse().unwrap_or_else(|_| die(format!("'{leds}' is not an LED count or 'auto'"))) };
        for d in list {
            let id = d.s_or("id", "").to_string();
            let Some(zi) = zone_index(&d, &zone) else { die(format!("{id} has no zone '{zone}'; see `lconnect zones`")) };
            let z = &d["zone_info"][zi];
            if !z.b("resizable") && !auto {
                die(format!("{id}: zone '{}' has a fixed LED count", z.s_or("name", "?")));
            }
            let max = z.get("max").and_then(|v| v.as_u64()).unwrap_or(0);
            let o = child(child(cfg, "zone_sizes"), &id).as_object_mut().unwrap();
            if auto {
                o.remove(&zi.to_string());
            } else {
                o.insert(zi.to_string(), json!(n.min(max)));
                println!("{id} zone '{}': {} LEDs", z.s_or("name", "?"), n.min(max));
            }
            if d.s("type") == Some("openrgb") && !d.b("controlled") {
                println!("note: {id} is not in openrgb.devices, so LConnect leaves it alone; add it in Settings or the config file");
            }
        }
    });
}

fn cmd_light(target: String, effect: String, color: Vec<String>, speed: i64, brightness: i64, direction: String, part: String) {
    let colors = if color.is_empty() { vec!["#ff0000".to_string()] } else { color };
    let spec = json!({"effect": effect, "colors": colors, "speed": speed, "brightness": brightness, "direction": direction});
    if effect == "same" && part == "all" {
        die("'same' only works with --part");
    }
    let fan_part = matches!(part.as_str(), "hub" | "ring" | "pump");
    if !fan_part && (target == "all" || target == "*") && part != "all" {
        die("a zone needs one OpenRGB device as the target; see `lconnect zones`");
    }
    // Put `spec` on one part of `entry`, or take that part's own effect away.
    let set_part = |entry: &mut Value, part: &str| {
        let regions = child(entry, "regions");
        let o = regions.as_object_mut().unwrap();
        if effect == "same" {
            o.remove(part);
        } else {
            o.insert(part.to_string(), spec.clone());
        }
        if o.is_empty() {
            entry.as_object_mut().unwrap().remove("regions");
        }
    };
    update_config(|cfg, devices| {
        let light = child(cfg, "lighting");
        let global = light.get("*").filter(|v| v.as_object().map(|o| !o.is_empty()).unwrap_or(false)).cloned();
        let base = || global.clone().unwrap_or_else(|| json!({"effect": "static", "colors": ["#ffffff"], "speed": 50, "brightness": 100, "direction": "cw"}));
        if target == "all" || target == "*" {
            if part == "all" {
                *light = json!({"*": spec});
            } else {
                if light.get("*").is_none() {
                    light.as_object_mut().unwrap().insert("*".into(), base());
                }
                for (_, entry) in light.as_object_mut().unwrap().iter_mut() {
                    if entry.is_object() {
                        set_part(entry, &part);
                    }
                }
            }
            return;
        }
        let kinds: &[&str] = if part == "all" {
            &["wireless", "lcd", "ledring", "openrgb", "nzxt"]
        } else if fan_part {
            &["wireless"]
        } else {
            ZONED
        };
        for id in resolve_targets(devices, &target, kinds) {
            let dev = devices.iter().find(|d| d.s("id") == Some(id.as_str()));
            if let Some(d) = dev {
                if d.s("type") == Some("openrgb") && !d.b("controlled") {
                    println!("note: {id} is not in openrgb.devices, so LConnect leaves it alone; add it in Settings or the config file");
                }
            }
            if part == "all" {
                light.as_object_mut().unwrap().insert(id, spec.clone());
                continue;
            }
            let parts: Vec<String> = dev.and_then(|d| d.get("parts")).and_then(|p| p.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let key = if fan_part { Some(part.clone()) } else { dev.and_then(|d| zone_index(d, &part)).map(lconnect::openrgb::zone_part) };
            let Some(key) = key.filter(|k| parts.contains(k)) else {
                println!("note: {id} has no separate {part}, so it was left alone");
                continue;
            };
            let o = light.as_object_mut().unwrap();
            let entry = o.entry(id).or_insert_with(base);
            if !entry.is_object() {
                *entry = base();
            }
            set_part(entry, &key);
        }
    });
}

fn read_layout(arg: &str) -> Value {
    if let Some((_, _, mods)) = lconnect::layout::presets().into_iter().find(|p| p.0 == arg) {
        return mods.map(Value::Array).unwrap_or(Value::Null);
    }
    let path = config::expand_user(arg);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let names: Vec<&str> = lconnect::layout::presets().iter().map(|p| p.0).collect();
            die(format!("{arg}: not a preset ({}) or a file", names.join(", ")))
        }
        Err(e) => die(format!("{arg}: {e}")),
    };
    let mut data: Value = serde_json::from_str(&text).unwrap_or_else(|e| die(format!("{arg}: {e}")));
    if data.is_object() {
        data = data.get("modules").cloned().unwrap_or(Value::Null);
    }
    if !data.is_null() && !data.as_array().map(|a| a.iter().all(|m| m.is_object())).unwrap_or(false) {
        die(format!("{arg}: expected a list of modules"));
    }
    data
}

#[allow(clippy::too_many_arguments)]
fn cmd_screen(target: String, mode: String, path: Option<String>, text: Option<String>, brightness: Option<i64>, rotation: Option<String>,
              fps: Option<i64>, background: Option<String>, dim: Option<i64>, layout: Option<String>, font: Option<String>) {
    let modules = layout.as_deref().map(read_layout);
    update_config(|cfg, devices| {
        for id in resolve_targets(devices, &target, &["lcd"]) {
            let s = child(child(cfg, "screens"), &id).as_object_mut().unwrap();
            s.insert("mode".into(), json!(mode));
            if let Some(p) = path.as_ref().filter(|p| !p.is_empty()) {
                s.insert("path".into(), json!(p));
            }
            if let Some(t) = text.as_ref().filter(|t| !t.is_empty()) {
                s.insert("text".into(), json!(t));
            }
            if let Some(b) = brightness {
                s.insert("brightness".into(), json!(b));
            }
            if let Some(r) = &rotation {
                s.insert("rotation".into(), json!(r.parse::<i64>().unwrap_or(0)));
            }
            if let Some(f) = fps {
                s.insert("fps".into(), json!(f));
            }
            if let Some(bg) = &background {
                let v = if bg.is_empty() {
                    String::new()
                } else {
                    let p = config::expand_user(bg);
                    std::path::absolute(&p).unwrap_or(p).to_string_lossy().to_string()
                };
                s.insert("bg_path".into(), json!(v));
            }
            if let Some(d) = dim {
                s.insert("bg_dim".into(), json!(d.clamp(0, 80)));
            }
            if let Some(m) = &modules {
                s.insert("modules".into(), m.clone());
            }
            if let Some(f) = &font {
                s.insert("font".into(), json!(if f == "default" || f == "sans" { "" } else { f.as_str() }));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn cmd_mc3(target: String, mode: Option<String>, color: Option<String>, brightness: Option<i64>, show: Option<String>,
           circulate: Option<i64>, unit: Option<String>, model: Option<String>) {
    let mut changes = Map::new();
    if let Some(m) = mode {
        changes.insert("mode".into(), json!(m));
    }
    if let Some(c) = color.filter(|c| !c.is_empty()) {
        changes.insert("color".into(), json!(if c.starts_with('#') { c } else { format!("#{c}") }));
    }
    if let Some(b) = brightness {
        changes.insert("brightness".into(), json!(b.clamp(0, 100)));
    }
    if let Some(s) = show {
        changes.insert("display".into(), json!(s));
        changes.insert("circulate".into(), json!(false));
    }
    if let Some(c) = circulate {
        changes.insert("circulate".into(), json!(c > 0));
        if c > 0 {
            changes.insert("interval".into(), json!(c));
        }
    }
    if let Some(u) = unit {
        changes.insert("unit".into(), json!(u.to_uppercase()));
    }
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        changes.insert("model".into(), json!(m));
    }
    update_config(|cfg, devices| {
        let targets = if target == "all" || target == "*" { vec!["*".to_string()] } else { resolve_targets(devices, &target, &["thermalright"]) };
        for id in targets {
            let entry = child(child(cfg, "thermalright"), &id).as_object_mut().unwrap();
            for (k, v) in &changes {
                entry.insert(k.clone(), v.clone());
            }
            println!("{id}: {}", py_json(&tr::spec_for(cfg, &id)));
        }
    });
}

fn cmd_memory_info(write: Option<PathBuf>) {
    let Some(info) = lconnect::sensors::dmi_memory_info("/sys/firmware/dmi/entries") else {
        die(if cfg!(windows) { "No memory speed in the SMBIOS tables" } else { "No memory speed in the SMBIOS tables (this needs root: sudo lconnect memory-info)" })
    };
    let text = py_json(&info);
    if let Some(path) = write {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, format!("{text}\n")) {
            die(format!("{}: {e}", path.display()));
        }
    }
    println!("{text}");
}

fn cmd_config(action: &str) {
    if action == "path" {
        println!("{}", config::config_path().display());
    } else {
        match config::load(None) {
            Ok(cfg) => println!("{}", serde_json::to_string_pretty(&cfg).unwrap_or_default()),
            Err(e) => die(e),
        }
    }
}

/// Windows: what else might hold the devices, and how Windows exposes each one.
#[cfg(windows)]
fn diag_windows() {
    let lower = |s: &str| s.to_ascii_lowercase();
    let run = |args: &[&str]| -> String {
        lconnect::platform::command(args[0]).args(&args[1..]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    };
    let suspects = ["l-connect", "lconnect", "lianli", "lian li", "nzxt", "cam.exe", "trcc", "thermalright", "openrgb", "signalrgb", "icue", "armoury"];
    let mine = ["lconnect.exe", "lconnect-gui.exe"];
    println!("Other programs running that may use the same devices:");
    let mut any = false;
    for line in run(&["tasklist", "/FO", "CSV", "/NH"]).lines() {
        let name = line.split(',').next().unwrap_or("").trim_matches('"').to_string();
        let l = lower(&name);
        if !mine.contains(&l.as_str()) && suspects.iter().any(|s| l.contains(s)) {
            println!("  process {name}");
            any = true;
        }
    }
    let svc = run(&["sc", "query", "type=", "service", "state=", "all"]);
    let mut current = String::new();
    let mut matched = false;
    for line in svc.lines() {
        let t = line.trim();
        if let Some(n) = t.strip_prefix("SERVICE_NAME:") {
            current = n.trim().to_string();
            matched = false;
        } else if let Some(d) = t.strip_prefix("DISPLAY_NAME:") {
            let d = d.trim();
            matched = suspects.iter().any(|s| lower(d).contains(s) || lower(&current).contains(s));
            if matched {
                print!("  service {current} ({d})");
                any = true;
            }
        } else if t.starts_with("STATE") && matched {
            println!(": {}", t.split_whitespace().last().unwrap_or("?"));
            matched = false;
        }
    }
    if !any {
        println!("  none found");
    }
    println!("HID interfaces of the supported devices:");
    // listing HID devices can stall on a busy device; don't let it hold up the rest
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(hid_listing());
    });
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
        }
        Err(_) => println!("  (Windows didn't finish listing HID devices within 15 s; skipping)"),
    }
}

#[cfg(windows)]
fn hid_listing() -> Vec<String> {
    let mut out = vec![];
    let api = lconnect::hidwin::hid_api(&[(0x0416, 0), (0x1a86, 0), (0x1cbe, 0), (0x1e71, 0)]);
    match api {
        Ok(api) => {
            let vids = [0x0416u16, 0x1a86, 0x1cbe, 0x1e71];
            let mut n = 0;
            for d in api.device_list().filter(|d| vids.contains(&d.vendor_id())) {
                n += 1;
                out.push(format!(
                    "  {:04x}:{:04x} interface {} usage page {:04x} usage {:04x} {}",
                    d.vendor_id(),
                    d.product_id(),
                    d.interface_number(),
                    d.usage_page(),
                    d.usage(),
                    d.product_string().unwrap_or("")
                ));
            }
            if n == 0 {
                out.push("  none".into());
            }
        }
        Err(e) => out.push(format!("  HID unavailable: {e}")),
    }
    out
}

fn cmd_diag(test_pattern: bool, polls: u32) {
    use lconnect::devices::lcd::LcdPanel;
    use lconnect::devices::wireless::{mac_str, WirelessController};
    use lconnect::ids;
    use lconnect::usbio::{find_all, locate};

    #[cfg(windows)]
    diag_windows();
    println!("Known Lian Li USB devices:");
    let mut all: Vec<(u16, u16)> = ids::TX_IDS.iter().chain(ids::RX_IDS).copied().collect();
    all.extend(ids::LCD_MODELS.iter().map(|m| m.0));
    all.push(ids::US88_LED_ID);
    all.extend(ids::DESKTOP_MODE_IDS.iter().map(|m| m.0));
    all.push(ids::THERMALRIGHT_LED_ID);
    for dev in find_all(&all) {
        let loc = locate(&dev);
        let ports: Vec<String> = loc.port_path.iter().map(|p| p.to_string()).collect();
        println!("  {:04x}:{:04x} bus {} port {} serial {}", loc.vid, loc.pid, loc.bus, ports.join("."), loc.serial.as_deref().unwrap_or("None"));
    }
    if WirelessController::present() {
        println!("Asking the wireless TX dongle for its master address (up to 90 s if it doesn't answer)...");
        match WirelessController::open() {
            Err(e) => println!("Wireless: {e}"),
            Ok(w) => {
                let master = w.master_mac();
                println!("Wireless master {} channel {}", mac_str(&master), w.channel());
                let mut raw: std::collections::BTreeMap<Vec<u8>, Vec<u8>> = Default::default();
                for _ in 0..polls {
                    if let Err(e) = w.poll() {
                        println!("  poll failed: {e}");
                    }
                    for rec in w.last_raw() {
                        raw.insert(rec[..6.min(rec.len())].to_vec(), rec);
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                println!("Records the receiver reported over {polls} polls: {}", raw.len());
                for rec in raw.values() {
                    let why = if rec.len() < 42 {
                        "short".to_string()
                    } else if rec[41] != 0x1C {
                        format!("bad marker {:02x}", rec[41])
                    } else if rec[18] == 0xFF {
                        if rec[..6] == master {
                            "own dongle".into()
                        } else {
                            format!("another master dongle on ch {}", rec[12])
                        }
                    } else if rec[..6] == [0u8; 6] {
                        "empty mac".into()
                    } else {
                        String::new()
                    };
                    let t = rec.get(18).map(|b| b.to_string()).unwrap_or("?".into());
                    let hexs: String = rec.iter().map(|b| format!("{b:02x}")).collect();
                    println!("  raw {} type={t} {}: {hexs}", mac_str(&rec[..6.min(rec.len())]), if why.is_empty() { "device" } else { &why });
                }
                let hx = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
                for d in w.snapshot().into_iter().chain(w.others()) {
                    let bound = if d.master_mac == master { "bound".to_string() } else { format!("master {}", mac_str(&d.master_mac)) };
                    let reports = if d.reported_fans == d.fan_count { String::new() } else { format!(" (reports {})", d.reported_fans) };
                    println!(
                        "  {:<34} {} rx={} ch={} fans={}{} rpm={:?} pwm={:?} types={} effect={} mblight={}{} seq={} {}",
                        d.info().name, d.id(), d.rx_type, d.channel, d.fan_count, reports, d.fan_rpms, d.current_pwm, hx(&d.fan_types),
                        hx(&d.effect_index), d.mb_sync as u8, if d.rpm_sync_suspected() { " rpm-sync=likely-on" } else { "" }, d.cmd_seq, bound
                    );
                }
                w.close();
            }
        }
    }
    for dev in find_all(&[ids::THERMALRIGHT_LED_ID]) {
        let cooler = match tr::ThermalrightLed::open(&dev) {
            Ok(c) => c,
            Err(e) => {
                println!("Thermalright LED: {e}");
                continue;
            }
        };
        match cooler.handshake(3) {
            Ok(Some((pm, sub))) => {
                let model = tr::model_by_pm(pm).map(|m| m.name).unwrap_or("not supported");
                println!("Thermalright LED {}: model byte {pm}, sub {sub} -> {model}", cooler.id());
            }
            _ => {
                let cached = tr::load_cached(&cooler.id()).map(|c| format!("{c:?}")).unwrap_or("none".into());
                println!("Thermalright LED {}: no handshake reply (it answers once per power cycle); cached: {cached}", cooler.id());
            }
        }
        if test_pattern {
            let mut vals = lconnect::sensors::Readings::new();
            vals.insert("mem_speed".into(), 8888.0);
            let mut mask = tr::display_mask("speed", &vals, "C");
            for m in mask.iter_mut().take(3) {
                *m = true;
            }
            let _ = cooler.show(&tr::compose(&mask, &[(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255), (255, 0, 255)]), Duration::from_secs(2));
            println!("  test pattern sent (8888, digits red/green/blue/white)");
        }
        cooler.close();
    }
    let s = lconnect::sensors::Sensors::new(&Value::Null);
    let mem: Vec<String> = ["mem_temp", "mem_speed", "mem_used_gb", "ram_used"]
        .iter()
        .map(|m| format!("{m}={}", s.read(m).map(|v| v.to_string()).unwrap_or("None".into())))
        .collect();
    let cpu = s.read("cpu_temp").map(|v| format!("{v:.1}")).unwrap_or("None".into());
    println!("CPU temperature: {cpu}");
    println!("Memory: {}", mem.join(", "));
    for p in lconnect::sensors::problems() {
        println!("  missing {p}");
    }
    for (vidpid, model) in ids::LCD_MODELS {
        for dev in find_all(&[*vidpid]) {
            let p = match LcdPanel::open(&dev, *model) {
                Ok(p) => p,
                Err(e) => {
                    println!("{}: {e}", model.name);
                    continue;
                }
            };
            if let Err(e) = p.initialize() {
                println!("{}: {e}", model.name);
                p.close();
                continue;
            }
            println!("{}: firmware {}", model.name, p.firmware().unwrap_or("None".into()));
            if p.is_aio() {
                match p.telemetry(Duration::from_secs(0)) {
                    Some(t) => println!("  coolant {}°C pump {} rpm fans {:?}", t.coolant_temp, t.pump_rpm, t.fan_rpm),
                    None => println!("  coolant ?°C pump ? rpm fans ?"),
                }
            }
            if test_pattern {
                use lconnect::draw;
                let mut pm = draw::to_pixmap(&draw::solid(model.width, model.height, (20, 20, 40)));
                let (w, h) = (model.width as f32, model.height as f32);
                for (x0, y0, x1, y1) in [(10.0, 10.0, w - 10.0, 18.0), (10.0, h - 18.0, w - 10.0, h - 10.0), (10.0, 10.0, 18.0, h - 10.0), (w - 18.0, 10.0, w - 10.0, h - 10.0)] {
                    draw::rect(&mut pm, x0, y0, x1, y1, (0, 200, 255));
                }
                draw::line(&mut pm, 0.0, 0.0, w, h, 6.0, (255, 80, 0));
                match p.push_image(&draw::to_rgb(&pm)) {
                    Ok(_) => println!("  test pattern sent"),
                    Err(e) => println!("  test pattern failed: {e}"),
                }
            }
            p.close();
        }
    }
}

fn main() {
    let cli = Cli::parse();
    let daemon = matches!(cli.command, Some(Cmd::Daemon { .. }));
    let base = if daemon { log::LevelFilter::Info } else { log::LevelFilter::Warn };
    let level = match (base, cli.verbose) {
        (_, 0) => base,
        (log::LevelFilter::Warn, 1) => log::LevelFilter::Info,
        _ => log::LevelFilter::Debug,
    };
    env_logger::Builder::new().filter_level(level).parse_env("LCONNECT_LOG").init();

    let Some(cmd) = cli.command else {
        use clap::CommandFactory;
        let _ = Cli::command().print_help();
        return;
    };
    match cmd {
        Cmd::Daemon { config } => {
            let svc = lconnect::service::Service::new(config).unwrap_or_else(|e| die(e));
            if let Err(e) = svc.run() {
                die(e);
            }
        }
        Cmd::Gui => {
            let gui = lconnect::platform::sibling_exe("lconnect-gui").unwrap_or_else(|| PathBuf::from("lconnect-gui"));
            match std::process::Command::new(&gui).status() {
                Ok(s) => std::process::exit(s.code().unwrap_or(0)),
                Err(e) => die(format!("cannot start {}: {e} (this build may have no GUI)", gui.display())),
            }
        }
        Cmd::Status { json } => cmd_status(json),
        Cmd::Fan { target, value, pump, sensor } => cmd_fan(target, value, pump, sensor),
        Cmd::Light { target, effect, color, speed, brightness, direction, part } => cmd_light(target, effect, color, speed, brightness, direction, part),
        Cmd::Screen { target, mode, path, text, brightness, rotation, fps, background, dim, layout, font } => {
            cmd_screen(target, mode, path, text, brightness, rotation, fps, background, dim, layout, font)
        }
        Cmd::Mc3 { target, mode, color, brightness, show, circulate, unit, model } => cmd_mc3(target, mode, color, brightness, show, circulate, unit, model),
        Cmd::Zones { target } => cmd_zones(target),
        Cmd::ZoneSize { target, zone, leds } => cmd_zone_size(target, zone, leds),
        Cmd::MemoryInfo { write } => cmd_memory_info(write),
        Cmd::Config { action } => cmd_config(&action),
        #[cfg(windows)]
        Cmd::Autostart { action } => match action.as_str() {
            "status" => println!("{}", if lconnect::platform::autostart_enabled() { "on" } else { "off" }),
            a => match lconnect::platform::set_autostart(a == "on") {
                Ok(()) => println!("autostart {a}"),
                Err(e) => die(e),
            },
        },
        Cmd::Diag { test_pattern, polls } => cmd_diag(test_pattern, polls),
        Cmd::NzxtTest { channel, leds, strips, seconds } => cmd_nzxt_test(channel, leds, strips, seconds),
    }
}

fn cmd_nzxt_test(channel: usize, leds: usize, strips: usize, seconds: u64) {
    use lconnect::devices::nzxt::{self, NzxtRgb};
    if !(1..=nzxt::CHANNELS).contains(&channel) || leds == 0 || leds > nzxt::MAX_LEDS || strips == 0 || strips > leds {
        die("channel must be 1-6, leds 1-168, strips 1..=leds");
    }
    let ch = channel - 1;
    let Some(dev) = lconnect::ids::NZXT_BOARD_RGB_IDS.iter().find_map(|(id, _)| lconnect::usbio::find_all(&[*id]).into_iter().next()) else {
        die("no NZXT board RGB controller found");
    };
    let board = NzxtRgb::open(&dev, "NZXT board").unwrap_or_else(|e| die(format!("{e} (quit LConnect from the tray first)")));
    // one lit strip (white) walking along the cable, 4 strips a second
    let frame = |k: usize| -> Vec<(u8, u8, u8)> {
        let lit = k % strips;
        (0..leds).map(|i| if i * strips / leds == lit { (255, 255, 255) } else { (0, 0, 0) }).collect()
    };
    let mut quiet_apply = nzxt::apply_packet(ch, leds);
    quiet_apply[0x0A] = 0;
    quiet_apply[0x0C] = 0;
    let tests: [(&str, &str); 4] = [
        ("A", "colours + static apply every frame (the old way)"),
        ("B", "direct frames (the current zip)"),
        ("C", "one static apply, then colours only"),
        ("D", "colours + apply with no transition bytes"),
    ];
    for (name, what) in tests {
        println!("Test {name}: {what}  ({seconds} s)");
        if name == "C" {
            board.write_raw(&[nzxt::colors_packet(ch, &frame(0)), nzxt::apply_packet(ch, leds)]).unwrap_or_else(|e| die(e));
        }
        let start = std::time::Instant::now();
        let mut k = 0;
        while start.elapsed() < Duration::from_secs(seconds) {
            let f = frame(k);
            let pkts: Vec<[u8; nzxt::PACKET]> = match name {
                "A" => vec![nzxt::colors_packet(ch, &f), nzxt::apply_packet(ch, leds)],
                "B" => vec![nzxt::direct_packet(ch, &f)],
                "C" => vec![nzxt::colors_packet(ch, &f)],
                _ => vec![nzxt::colors_packet(ch, &f), quiet_apply],
            };
            if let Err(e) = board.write_raw(&pkts) {
                println!("  write failed: {e}");
            }
            k += 1;
            std::thread::sleep(Duration::from_millis(250));
        }
        // dark gap between tests
        let _ = board.write_raw(&[nzxt::colors_packet(ch, &vec![(0, 0, 0); leds]), nzxt::apply_packet(ch, leds)]);
        std::thread::sleep(Duration::from_secs(2));
    }
    println!("Done. Start LConnect again; it puts your own effect back.");
}
