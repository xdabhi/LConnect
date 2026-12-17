//! The LConnect control panel window.

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(e) = lconnect::gui::run() {
        eprintln!("lconnect-gui: {e}");
        std::process::exit(1);
    }
}
