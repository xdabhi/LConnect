//! Render each LCD preset to PNG files (for eyeballing against the Python version).
use lconnect::{layout, render};
use serde_json::{json, Value};

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "/tmp".into());
    let mut vals = layout::Values::new();
    for (k, v) in [("cpu_temp", 55.0), ("gpu_temp", 90.0), ("cpu_load", 37.0), ("gpu_load", 81.0), ("cpu_freq", 4890.0), ("coolant_temp", 31.0)] {
        vals.insert(k.into(), Some(v));
    }
    let now = chrono::Local::now();
    for (key, _, mods) in layout::presets() {
        let mut spec = json!({"mode": "sensors", "metrics": ["cpu_temp", "gpu_temp", "cpu_load", "coolant_temp"]});
        if key.contains("ink") || key == "top_stats" { spec["background"] = json!("#f2efe8"); }
        if let Some(m) = mods { spec["modules"] = Value::Array(m); }
        let img = render::render_dashboard((480, 480), &spec, &vals, Some(now), None);
        img.save(format!("{out}/rs_{key}.png")).unwrap();
    }
    let img = render::render_dashboard((1920, 480), &json!({"metrics": ["cpu_temp", "gpu_temp", "cpu_load", "gpu_load"]}), &vals, Some(now), None);
    img.save(format!("{out}/rs_wide.png")).unwrap();
}
