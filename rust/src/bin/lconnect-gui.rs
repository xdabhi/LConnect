//! The LConnect control panel window.
//!
//! On Windows, `lconnect-gui --tray` is the background mode instead: it runs the daemon
//! with a notification-area icon and no window (see `lconnect::tray`).

// no console window behind the app on Windows
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--tray") {
        init_file_log();
        if let Err(e) = lconnect::tray::run() {
            log::error!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(e) = lconnect::gui::run() {
        eprintln!("lconnect-gui: {e}");
        std::process::exit(1);
    }
}

/// The tray mode has no console, so it logs to %LOCALAPPDATA%\lconnect\lconnect.log
/// (started fresh when it passes 1 MB).
#[cfg(windows)]
fn init_file_log() {
    let dir = lconnect::platform::state_base().join("lconnect");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("lconnect.log");
    let big = std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false);
    let file = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(&path);
    let mut b = env_logger::Builder::new();
    b.filter_level(log::LevelFilter::Info).parse_env("LCONNECT_LOG");
    if let Ok(f) = file {
        b.target(env_logger::Target::Pipe(Box::new(f)));
    }
    b.init();
}
