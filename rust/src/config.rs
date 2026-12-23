//! Configuration file (JSON) shared by the daemon, CLI and GUI.
//!
//! The config stays a free-form JSON value, exactly as the Python version keeps
//! a dict, so unknown keys survive and the file format doesn't change.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Keys whose dict values replace the default instead of being merged into it.
const REPLACE_KEYS: &[&str] = &["cooling", "lighting", "sync", "screens", "curves", "names", "wireless_fans", "thermalright"];

pub fn default_curves() -> Value {
    json!({
        "Silent": {"sensor": "cpu_temp", "points": [[30, 20], [50, 30], [65, 50], [80, 80], [90, 100]]},
        "Balanced": {"sensor": "cpu_temp", "points": [[30, 30], [50, 45], [65, 65], [78, 90], [85, 100]]},
        "Performance": {"sensor": "cpu_temp", "points": [[30, 50], [50, 65], [65, 85], [75, 100]]},
        "Coolant": {"sensor": "coolant_temp", "points": [[25, 30], [30, 45], [35, 70], [40, 100]]},
    })
}

pub fn default_config() -> Value {
    json!({
        "version": 1,
        // devices: which OpenRGB devices LConnect drives. null = take the list from
        // $LCONNECT_OPENRGB_DEVICES (the NixOS module sets it), else none at all.
        "openrgb": {"enabled": true, "host": "127.0.0.1", "port": 6742, "devices": null},
        "curves": default_curves(),
        "cooling": {},
        "lighting": {"*": {"effect": "rainbow_wave", "colors": ["#ff0000"], "speed": 40, "brightness": 100}},
        "screens": {},
        "sensors": {"cpu_temp": "auto", "gpu_temp": "auto"},
        "names": {},
        "wireless_fans": {},
        "thermalright": {},
    })
}

/// "sensor": temperature that drives the curve for this group; "" uses the curve's own sensor.
pub fn default_cooling() -> Value {
    json!({"mode": "curve", "curve": "Balanced", "percent": 50, "sensor": ""})
}
pub fn default_pump() -> Value {
    json!({"mode": "fixed", "curve": "Coolant", "percent": 80, "sensor": ""})
}
pub fn default_screen() -> Value {
    json!({
        "mode": "sensors",
        "path": "",
        "brightness": 80,
        "rotation": null,
        "fps": 24,
        "metrics": ["cpu_temp", "gpu_temp", "coolant_temp", "cpu_load"],
        "accent": "#00d1ff",
        "background": "#05070c",
        "text": "",
        "modules": null,
        "bg_path": "",
        "bg_dim": 0,
        "font": "",
    })
}

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).or_else(|| std::env::var_os("HOME")).filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand_user(p: &str) -> PathBuf {
    if p == "~" {
        return home();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest);
    }
    PathBuf::from(p)
}

pub fn config_dir() -> PathBuf {
    crate::platform::config_base().join("lconnect")
}

pub fn config_path() -> PathBuf {
    match std::env::var("LCONNECT_CONFIG") {
        Ok(p) if !p.is_empty() => PathBuf::from(p),
        _ => config_dir().join("config.json"),
    }
}

pub fn merge(base: &Value, over: &Value) -> Value {
    let mut out = base.clone();
    if let (Some(o), Some(m)) = (out.as_object_mut(), over.as_object()) {
        for (k, v) in m {
            if v.is_object() && o.get(k).map(|x| x.is_object()).unwrap_or(false) && !REPLACE_KEYS.contains(&k.as_str()) {
                let merged = merge(&o[k], v);
                o.insert(k.clone(), merged);
            } else {
                o.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

pub fn load(path: Option<&Path>) -> anyhow::Result<Value> {
    let p = path.map(PathBuf::from).unwrap_or_else(config_path);
    match std::fs::read_to_string(&p) {
        Ok(text) => {
            let data: Value = serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
            Ok(merge(&default_config(), &data))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default_config()),
        Err(e) => Err(anyhow::anyhow!("{}: {e}", p.display())),
    }
}

/// JSON text as Python's json.dump(indent=2, sort_keys=True) writes it, plus a newline.
pub fn to_text(cfg: &Value) -> String {
    // serde_json's Map is a BTreeMap here (no preserve_order), so keys come out sorted.
    let mut s = serde_json::to_string_pretty(cfg).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

pub fn save(cfg: &Value, path: Option<&Path>) -> anyhow::Result<()> {
    let p = path.map(PathBuf::from).unwrap_or_else(config_path);
    let dir = p.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".config.{}.json", std::process::id()));
    std::fs::write(&tmp, to_text(cfg))?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

fn overlay(base: Value, over: Option<&Value>) -> Value {
    let mut out = base;
    if let (Some(o), Some(Value::Object(m))) = (out.as_object_mut(), over) {
        for (k, v) in m {
            o.insert(k.clone(), v.clone());
        }
    }
    out
}

pub fn cooling_for(cfg: &Value, dev_id: &str) -> Value {
    overlay(default_cooling(), cfg.get("cooling").and_then(|c| c.get(dev_id)))
}

pub fn pump_for(cfg: &Value, dev_id: &str) -> Value {
    overlay(default_pump(), cfg.get("cooling").and_then(|c| c.get(dev_id)).and_then(|c| c.get("pump")))
}

pub fn lighting_for(cfg: &Value, dev_id: &str) -> Option<Value> {
    let light = cfg.get("lighting")?;
    let spec = light.get(dev_id).or_else(|| light.get("*"))?;
    if spec.is_null() || spec.as_object().map(|o| o.is_empty()).unwrap_or(false) {
        return None;
    }
    Some(spec.clone())
}

pub fn screen_for(cfg: &Value, dev_id: &str) -> Value {
    overlay(default_screen(), cfg.get("screens").and_then(|c| c.get(dev_id)))
}

/// OpenRGB devices LConnect may control (see default_config()["openrgb"]["devices"]).
pub fn openrgb_selectors(cfg: &Value) -> Vec<String> {
    let devices = cfg.get("openrgb").and_then(|o| o.get("devices"));
    let list: Vec<Value> = match devices {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Null) | None => {
            let env = std::env::var("LCONNECT_OPENRGB_DEVICES").unwrap_or_default();
            let env = env.trim();
            if env.is_empty() {
                // Windows has no NixOS module to pick devices; the RAM is the usual one
                // and leaving the rest alone keeps OpenRGB off the Lian Li controllers.
                return if cfg!(windows) { vec!["type:ram".to_string()] } else { vec![] };
            }
            match serde_json::from_str::<Value>(env) {
                Ok(Value::Array(a)) => a,
                Ok(v) => vec![v],
                Err(_) => env.split(',').map(|s| Value::String(s.to_string())).collect(),
            }
        }
        Some(v) => vec![v.clone()],
    };
    list.iter()
        .map(|d| match d {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string().trim().to_string(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn interpolate(points: &[(f64, f64)], x: f64) -> f64 {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if pts.is_empty() {
        return 100.0;
    }
    if x <= pts[0].0 {
        return pts[0].1;
    }
    if x >= pts[pts.len() - 1].0 {
        return pts[pts.len() - 1].1;
    }
    for w in pts.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if x0 <= x && x <= x1 {
            if x1 == x0 {
                return y1;
            }
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
    }
    pts[pts.len() - 1].1
}

pub fn curve_points(curve: &Value) -> Vec<(f64, f64)> {
    curve
        .get("points")
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some((num(p.first()?)?, num(p.get(1)?)?))
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Small helpers for reading JSON values the way Python's dict.get does.

pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// Python truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

pub trait Get {
    fn s(&self, key: &str) -> Option<&str>;
    fn s_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str;
    fn f(&self, key: &str) -> Option<f64>;
    fn f_or(&self, key: &str, default: f64) -> f64;
    fn b(&self, key: &str) -> bool;
}

impl Get for Value {
    fn s(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
    /// Like `d.get(key) or default` for strings: empty or missing gives the default.
    fn s_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        match self.get(key).and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s,
            _ => default,
        }
    }
    fn f(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(num)
    }
    fn f_or(&self, key: &str, default: f64) -> f64 {
        self.f(key).unwrap_or(default)
    }
    fn b(&self, key: &str) -> bool {
        truthy(self.get(key))
    }
}

pub fn obj() -> Value {
    Value::Object(Map::new())
}

/// `d.setdefault(key, {})` for a JSON object; returns the child object.
pub fn child<'a>(v: &'a mut Value, key: &str) -> &'a mut Value {
    if !v.is_object() {
        *v = obj();
    }
    let o = v.as_object_mut().unwrap();
    let e = o.entry(key.to_string()).or_insert_with(obj);
    if !e.is_object() {
        *e = obj();
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_replaces_device_sections() {
        let cfg = merge(&default_config(), &json!({"lighting": {"x": {"effect": "static"}}, "openrgb": {"port": 1}}));
        assert!(cfg["lighting"].get("*").is_none());
        assert_eq!(cfg["openrgb"]["port"], 1);
        assert_eq!(cfg["openrgb"]["host"], "127.0.0.1");
    }

    #[test]
    fn interpolation() {
        let pts = [(30.0, 30.0), (50.0, 45.0)];
        assert_eq!(interpolate(&pts, 10.0), 30.0);
        assert_eq!(interpolate(&pts, 40.0), 37.5);
        assert_eq!(interpolate(&pts, 90.0), 45.0);
        assert_eq!(interpolate(&[], 40.0), 100.0);
    }

    #[test]
    fn sorted_pretty_text() {
        let t = to_text(&json!({"b": 1, "a": [1, 2]}));
        assert_eq!(t, "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": 1\n}\n");
    }
}
