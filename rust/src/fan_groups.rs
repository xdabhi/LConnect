//! What the Cooling page shows, kept apart from the GUI so it can be tested
//! headless (gui/fan_groups.py).
//!
//! One row per fan group the daemon reports (a wireless fan group, an AIO's
//! radiator fans, an AIO's pump). Each row keeps its own curve: picking a
//! preset points the row at that shared curve, and editing the points saves a
//! private copy under `custom:<device id>:<part>` so other rows using the same
//! preset don't change with it.

use crate::config::{self, child, Get};
use crate::layout::py_round;
use serde_json::{json, Value};

pub const CUSTOM_PREFIX: &str = "custom:";
pub const BASE_SENSORS: &[&str] = &["cpu_temp", "gpu_temp", "coolant_temp"];

/// Pump speed range the daemon maps 0-100 % onto, by wireless kind.
fn pump_rpm(kind: &str) -> (i64, i64) {
    match kind {
        "h2s" => (1600, 3200),
        _ => (1600, 2500),
    }
}

pub fn sensor_label(key: &str) -> String {
    match key {
        "cpu_temp" => "CPU".into(),
        "gpu_temp" => "GPU".into(),
        "coolant_temp" => "Coolant".into(),
        _ => key.strip_prefix("hwmon:").unwrap_or(key).to_string(),
    }
}

pub fn has_label(key: &str) -> bool {
    BASE_SENSORS.contains(&key)
}

pub fn custom_name(dev_id: &str, part: &str) -> String {
    format!("{CUSTOM_PREFIX}{dev_id}:{part}")
}

pub fn is_custom(name: &str) -> bool {
    name.starts_with(CUSTOM_PREFIX)
}

/// Curves the user can pick by name: everything but the rows' private copies.
pub fn presets(cfg: &Value) -> Vec<String> {
    let mut v: Vec<String> = cfg
        .get("curves")
        .and_then(|c| c.as_object())
        .map(|m| m.keys().filter(|k| !is_custom(k)).cloned().collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub dev_id: String,
    pub part: &'static str,
    pub name: String,
    pub count: Option<i64>,
    pub rpm: Option<i64>,
    pub pct: Option<f64>,
    pub pump_rpm_range: Option<(i64, i64)>,
}

fn rpm_avg(values: Option<&Value>) -> Option<i64> {
    let vals: Vec<f64> = values?.as_array()?.iter().filter_map(config::num).filter(|v| *v != 0.0).map(|v| v.trunc()).collect();
    if vals.is_empty() {
        return None;
    }
    Some(py_round(vals.iter().sum::<f64>() / vals.len() as f64))
}

/// One entry per controllable fan group, in the daemon's device order.
pub fn groups(status: &Value) -> Vec<Group> {
    let mut out = Vec::new();
    for d in status.get("devices").and_then(|d| d.as_array()).into_iter().flatten() {
        let wireless = d.s("type") == Some("wireless");
        let wired_aio = d.s("type") == Some("lcd") && d.b("is_aio") && !d.b("wireless_mode");
        if !(wireless || wired_aio) {
            continue;
        }
        let aio = d.b("is_aio");
        let cooling = d.get("cooling").cloned().unwrap_or(Value::Null);
        let display = d.s("display").unwrap_or("");
        let id = d.s("id").unwrap_or("").to_string();
        out.push(Group {
            dev_id: id.clone(),
            part: "fans",
            name: if aio { format!("{display} · radiator fans") } else { display.to_string() },
            count: Some(if wireless { d.f("fan_count").unwrap_or(0.0) as i64 } else { 3 }),
            rpm: rpm_avg(d.get("fan_rpm")),
            pct: cooling.f("fan_pct"),
            pump_rpm_range: None,
        });
        if aio {
            out.push(Group {
                dev_id: id,
                part: "pump",
                name: format!("{display} · pump"),
                count: None,
                rpm: if d.b("pump_rpm") { d.f("pump_rpm").map(|v| v as i64) } else { None },
                pct: cooling.f("pump_pct"),
                pump_rpm_range: if wireless { Some(pump_rpm(d.s("kind").unwrap_or(""))) } else { None },
            });
        }
    }
    out
}

pub fn spec_for(cfg: &Value, dev_id: &str, part: &str) -> Value {
    if part == "pump" {
        config::pump_for(cfg, dev_id)
    } else {
        config::cooling_for(cfg, dev_id)
    }
}

pub fn default_spec(part: &str) -> Value {
    if part == "pump" {
        config::default_pump()
    } else {
        config::default_cooling()
    }
}

/// The temperature that drives a row: its own choice, else its curve's.
pub fn effective_sensor(cfg: &Value, spec: &Value) -> String {
    if let Some(s) = spec.s("sensor").filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    cfg.get("curves")
        .and_then(|c| c.get(spec.s("curve").unwrap_or("")))
        .and_then(|c| c.s("sensor"))
        .unwrap_or("cpu_temp")
        .to_string()
}

pub fn curve_points(cfg: &Value, name: &str) -> Vec<[f64; 2]> {
    let defaults = config::default_curves();
    let curve = cfg
        .get("curves")
        .and_then(|c| c.get(name))
        .filter(|c| config::truthy(Some(c)))
        .or_else(|| defaults.get(name))
        .unwrap_or(&defaults["Balanced"]);
    curve
        .get("points")
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some([config::num(p.first()?)?, config::num(p.get(1)?)?])
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn control_text(spec: &Value) -> String {
    match spec.s("mode").unwrap_or("curve") {
        "fixed" => format!("Fixed {}%", spec.f_or("percent", 50.0) as i64),
        "hardware" => "Hardware".into(),
        _ => {
            let name = spec.s("curve").unwrap_or("");
            if is_custom(name) {
                "Curve · Custom".into()
            } else {
                format!("Curve · {name}")
            }
        }
    }
}

pub fn temp_text(cfg: &Value, spec: &Value, values: &Value) -> String {
    let key = effective_sensor(cfg, spec);
    match values.get(&key).and_then(|v| v.as_f64()) {
        Some(v) => format!("{}  {v:.0}°C", sensor_label(&key)),
        None => format!("{}  --", sensor_label(&key)),
    }
}

pub fn speed_text(group: &Group, spec: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(r) = group.rpm.filter(|r| *r != 0) {
        parts.push(format!("{r} RPM"));
    }
    let hardware = spec.s("mode") == Some("hardware");
    match group.pct {
        Some(p) if !hardware => parts.push(format!("{p:.0}%")),
        _ => parts.push(if hardware { "hardware".into() } else { "--".into() }),
    }
    parts.join(" · ")
}

pub fn pct_to_rpm(pct: f64, rng: (i64, i64)) -> i64 {
    let (lo, hi) = rng;
    py_round(lo as f64 + pct.clamp(0.0, 100.0) / 100.0 * (hi - lo) as f64)
}

/// Write one row's settings into cfg. `preset` is the shared curve the row
/// points at, or None for its own copy of `points`. Pointing back at a preset
/// drops the row's private copy.
#[allow(clippy::too_many_arguments)]
pub fn apply_row(cfg: &mut Value, dev_id: &str, part: &str, mode: &str, sensor: &str, percent: i64, preset: Option<&str>, points: &[[f64; 2]]) {
    if cfg.get("curves").map(|c| !c.is_object()).unwrap_or(true) {
        cfg["curves"] = config::default_curves();
    }
    let own = custom_name(dev_id, part);
    let mut pts: Vec<[f64; 2]> = points.to_vec();
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let has_preset = preset.filter(|p| cfg["curves"].get(*p).is_some());
    let curve = match has_preset {
        Some(p) if curve_points(cfg, p) == pts => {
            cfg["curves"].as_object_mut().unwrap().remove(&own);
            p.to_string()
        }
        _ => {
            let s = if sensor.is_empty() { "cpu_temp" } else { sensor };
            cfg["curves"][&own] = json!({"sensor": s, "points": pts});
            own
        }
    };
    let spec = json!({"mode": mode, "curve": curve, "percent": percent, "sensor": sensor});
    let entry = child(child(cfg, "cooling"), dev_id);
    if part == "pump" {
        entry["pump"] = spec;
    } else if let (Some(e), Value::Object(s)) = (entry.as_object_mut(), spec) {
        e.extend(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Value {
        json!({
            "values": {"cpu_temp": 46.0, "gpu_temp": 30.0, "coolant_temp": 31.5},
            "devices": [
                {"id": "aa:01", "type": "wireless", "kind": "h2s", "display": "HydroShift II LCD-S", "is_aio": true,
                 "fan_count": 3, "fan_rpm": [0, 0, 0], "pump_rpm": 2543, "cooling": {"fan_pct": 60.0, "pump_pct": 80.0}},
                {"id": "bb:02", "type": "wireless", "kind": "cl", "display": "UNI FAN CL Wireless", "is_aio": false,
                 "fan_count": 3, "fan_rpm": [1400, 1462, 0], "cooling": {"fan_pct": 45.0}},
                {"id": "lcd:1", "type": "lcd", "is_aio": true, "wireless_mode": true, "display": "HydroShift (USB)"},
                {"id": "ram", "type": "openrgb", "display": "ENE DRAM"},
            ],
        })
    }

    #[test]
    fn groups_lists_fans_and_pumps() {
        let g = groups(&status());
        let keys: Vec<(&str, &str)> = g.iter().map(|x| (x.dev_id.as_str(), x.part)).collect();
        assert_eq!(keys, vec![("aa:01", "fans"), ("aa:01", "pump"), ("bb:02", "fans")]);
        assert!(g[0].name.ends_with("radiator fans") && g[0].rpm.is_none() && g[0].pct == Some(60.0));
        assert_eq!((g[1].rpm, g[1].pump_rpm_range, g[1].count), (Some(2543), Some((1600, 3200)), None));
        assert_eq!((g[2].rpm, g[2].count), (Some(1431), Some(3)));
    }

    #[test]
    fn wired_aio_shows_when_not_in_wireless_mode() {
        let st = json!({"devices": [{"id": "lcd:1", "type": "lcd", "is_aio": true, "wireless_mode": false, "display": "H2",
                                     "fan_rpm": [900, 0, 0], "pump_rpm": 2600, "cooling": null}]});
        let g = groups(&st);
        assert_eq!(g.iter().map(|x| x.part).collect::<Vec<_>>(), vec!["fans", "pump"]);
        assert!(g[1].pump_rpm_range.is_none());
    }

    #[test]
    fn texts() {
        let c = config::default_config();
        let st = status();
        let spec = spec_for(&c, "bb:02", "fans");
        assert_eq!(control_text(&spec), "Curve · Balanced");
        assert_eq!(temp_text(&c, &spec, &st["values"]), "CPU  46°C");
        assert_eq!(speed_text(&groups(&st)[2], &spec), "1431 RPM · 45%");
        assert_eq!(control_text(&spec_for(&c, "aa:01", "pump")), "Fixed 80%");
        assert_eq!(control_text(&json!({"mode": "hardware"})), "Hardware");
        let g = Group { dev_id: String::new(), part: "fans", name: String::new(), count: None, rpm: None, pct: None, pump_rpm_range: None };
        assert_eq!(speed_text(&g, &json!({"mode": "hardware"})), "hardware");
        assert_eq!(temp_text(&c, &json!({"curve": "Coolant", "sensor": ""}), &json!({})), "Coolant  --");
    }

    #[test]
    fn apply_row_keeps_preset_when_unchanged() {
        let mut c = config::default_config();
        let pts = curve_points(&c, "Silent");
        apply_row(&mut c, "bb:02", "fans", "curve", "gpu_temp", 50, Some("Silent"), &pts);
        assert_eq!(c["cooling"]["bb:02"], json!({"mode": "curve", "curve": "Silent", "percent": 50, "sensor": "gpu_temp"}));
        assert!(!c["curves"].as_object().unwrap().keys().any(|n| is_custom(n)));
    }

    #[test]
    fn apply_row_saves_own_copy_when_edited_and_drops_it_later() {
        let mut c = config::default_config();
        apply_row(&mut c, "aa:01", "pump", "curve", "coolant_temp", 80, None, &[[30.0, 25.0], [70.0, 100.0]]);
        let own = custom_name("aa:01", "pump");
        assert_eq!(c["cooling"]["aa:01"]["pump"]["curve"], json!(own));
        assert_eq!(c["curves"][&own], json!({"sensor": "coolant_temp", "points": [[30.0, 25.0], [70.0, 100.0]]}));
        assert!(!presets(&c).contains(&own));
        assert!(c["cooling"]["aa:01"].get("mode").is_none());
        assert_eq!(config::pump_for(&c, "aa:01")["curve"], json!(own));
        let pts = curve_points(&c, "Coolant");
        apply_row(&mut c, "aa:01", "pump", "fixed", "coolant_temp", 70, Some("Coolant"), &pts);
        assert!(c["curves"].get(&own).is_none());
        assert_eq!(c["cooling"]["aa:01"]["pump"]["curve"], json!("Coolant"));
    }

    #[test]
    fn effective_sensor_and_rpm() {
        let c = config::default_config();
        assert_eq!(effective_sensor(&c, &json!({"curve": "Coolant", "sensor": ""})), "coolant_temp");
        assert_eq!(effective_sensor(&c, &json!({"curve": "Coolant", "sensor": "gpu_temp"})), "gpu_temp");
        assert_eq!(pct_to_rpm(50.0, (1600, 3200)), 2400);
        assert_eq!(pct_to_rpm(150.0, (1600, 3200)), 3200);
    }
}
