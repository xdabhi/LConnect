//! LConnect control panel (egui). Port of lconnect/gui/app.py.
//!
//! The window talks to the daemon over the same IPC socket as the CLI. All
//! socket calls run on a background thread so a slow daemon never freezes the UI.

mod colour_dialog;
pub mod pages;
pub mod screens;
pub mod theme;
pub mod widgets;

use crate::config;
use crate::ipc::{args, IpcClient, IpcError};
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use theme::{ThemeState, Tokens};

const REFRESH: Duration = Duration::from_millis(1500);

enum Req {
    Refresh,
    SetConfig(Value),
    StartDaemon,
    Systemctl(Vec<String>),
}

enum Resp {
    Config { cfg: Value, sources: Vec<String>, socket: String },
    Status(Value),
    Error { msg: String, can_start: bool },
    Applied(Value),
    ApplyFailed(String),
    Message(String, String),
}

fn backend(rx: Receiver<Req>, tx: Sender<Resp>, ctx: egui::Context) {
    let mut client = IpcClient::new(None, Duration::from_secs(5));
    let mut connected = false;
    let send = |r: Resp| {
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    loop {
        let req = match rx.recv_timeout(REFRESH) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Req::Refresh,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match req {
            Req::Refresh => {}
            Req::SetConfig(cfg) => {
                let res = client.call("set_config", args(json!({"config": cfg}))).and_then(|_| client.call("get_config", Default::default()));
                match res {
                    Ok(r) => send(Resp::Applied(r.get("config").cloned().unwrap_or(cfg))),
                    Err(e) => send(Resp::ApplyFailed(format!("Could not apply settings: {e}"))),
                }
                continue;
            }
            Req::StartDaemon => {
                start_daemon();
                std::thread::sleep(Duration::from_millis(1500));
            }
            Req::Systemctl(a) => {
                let out = std::process::Command::new("systemctl").arg("--user").args(&a).output();
                let text = match out {
                    Ok(o) => format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).trim().to_string(),
                    Err(e) => e.to_string(),
                };
                send(Resp::Message("systemd".into(), if text.is_empty() { "Done".into() } else { text }));
                continue;
            }
        }
        // refresh
        let res: Result<Value, IpcError> = (|| {
            if !connected {
                let cfg = client.call("get_config", Default::default())?.get("config").cloned().unwrap_or_else(config::default_config);
                let sources = client
                    .call("sensors", Default::default())
                    .ok()
                    .and_then(|s| s.get("sources").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
                    .unwrap_or_else(|| vec!["auto".to_string()]);
                let socket = client.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                connected = true;
                send(Resp::Config { cfg, sources, socket });
            }
            client.call("status", Default::default())
        })();
        match res {
            Ok(st) => send(Resp::Status(st)),
            Err(IpcError::NotRunning(_)) => {
                connected = false;
                send(Resp::Error {
                    msg: "The LConnect daemon is not running, so devices can't be controlled. Start it here or with: systemctl --user start lconnect".into(),
                    can_start: true,
                });
            }
            Err(e) => {
                connected = false;
                send(Resp::Error { msg: format!("Daemon error: {e}"), can_start: false });
            }
        }
    }
}

fn start_daemon() {
    if crate::sensors::which("systemctl").is_some() {
        let ok = std::process::Command::new("systemctl").args(["--user", "start", "lconnect.service"]).status().map(|s| s.success()).unwrap_or(false);
        if ok {
            return;
        }
    }
    // fall back to the lconnect binary next to us (or on PATH)
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("lconnect"))).filter(|p| p.exists());
    let bin = exe.map(|p| p.into_os_string()).unwrap_or_else(|| "lconnect".into());
    use std::os::unix::process::CommandExt;
    let _ = std::process::Command::new(bin)
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn();
}

/// What every page can read and change.
pub struct Shared {
    pub cfg: Value,
    pub status: Value,
    pub values: Value,
    pub sources: Vec<String>,
    pub socket: String,
    /// Bumped whenever the config was (re)loaded from the daemon, so pages reload their editors.
    pub config_gen: u64,
    pub theme: ThemeState,
    pub message: Option<(String, String)>,
    tx: Sender<Req>,
    toast: Option<(String, Instant)>,
    pending_apply: bool,
}

impl Shared {
    pub fn push_config(&mut self) {
        self.pending_apply = true;
        let _ = self.tx.send(Req::SetConfig(self.cfg.clone()));
    }

    pub fn start_daemon(&self) {
        let _ = self.tx.send(Req::StartDaemon);
    }

    pub fn systemctl(&self, a: &[&str]) {
        let _ = self.tx.send(Req::Systemctl(a.iter().map(|s| s.to_string()).collect()));
    }

    pub fn tell(&mut self, title: &str, text: impl Into<String>) {
        self.message = Some((title.to_string(), text.into()));
    }

    pub fn devices(&self) -> Vec<Value> {
        self.status.get("devices").and_then(|d| d.as_array()).cloned().unwrap_or_default()
    }

    pub fn tokens(&self) -> Tokens {
        self.theme.tokens()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Overview,
    Cooling,
    Lighting,
    Screens,
    RamCooler,
    Settings,
}

const PAGES: [(Page, &str); 6] = [
    (Page::Overview, "Overview"),
    (Page::Cooling, "Cooling"),
    (Page::Lighting, "Lighting"),
    (Page::Screens, "Screens"),
    (Page::RamCooler, "RAM cooler"),
    (Page::Settings, "Settings"),
];

pub struct App {
    sh: Shared,
    rx: Receiver<Resp>,
    page: Page,
    banner: Option<(String, bool)>,
    cooling: pages::Cooling,
    lighting: pages::Lighting,
    screens: screens::Screens,
    mc3: pages::RamCooler,
    settings: pages::Settings,
    focused: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (req_tx, req_rx) = channel();
        let (resp_tx, resp_rx) = channel();
        let ctx = cc.egui_ctx.clone();
        std::thread::Builder::new().name("lconnect-ipc".into()).spawn(move || backend(req_rx, resp_tx, ctx)).expect("thread");
        install_fonts(&cc.egui_ctx);
        let mut theme = ThemeState::new();
        theme.update(&cc.egui_ctx, true);
        App {
            sh: Shared {
                cfg: config::default_config(),
                status: Value::Null,
                values: json!({}),
                sources: vec!["auto".into()],
                socket: String::new(),
                config_gen: 0,
                theme,
                message: None,
                tx: req_tx,
                toast: None,
                pending_apply: false,
            },
            rx: resp_rx,
            page: Page::Overview,
            banner: None,
            cooling: Default::default(),
            lighting: Default::default(),
            screens: Default::default(),
            mc3: Default::default(),
            settings: Default::default(),
            focused: true,
        }
    }

    fn poll(&mut self) {
        while let Ok(r) = self.rx.try_recv() {
            match r {
                Resp::Config { cfg, sources, socket } => {
                    self.sh.cfg = cfg;
                    self.sh.sources = sources;
                    self.sh.socket = socket;
                    self.sh.config_gen += 1;
                }
                Resp::Status(st) => {
                    self.banner = None;
                    self.sh.values = st.get("values").cloned().unwrap_or_else(|| json!({}));
                    self.sh.status = st;
                }
                Resp::Error { msg, can_start } => self.banner = Some((msg, can_start)),
                Resp::Applied(cfg) => {
                    // like the Qt app, editors keep what's on screen; only a (re)connect reloads them
                    self.sh.cfg = cfg;
                    self.sh.pending_apply = false;
                    self.sh.toast = Some(("Applied".into(), Instant::now()));
                }
                Resp::ApplyFailed(e) => {
                    self.sh.pending_apply = false;
                    self.sh.tell("LConnect", e);
                }
                Resp::Message(title, text) => self.sh.tell(&title, text),
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        // pick up a desktop light/dark switch, probing again when the window regains focus
        let focused = ctx.input(|i| i.focused);
        self.sh.theme.update(ctx, focused && !self.focused);
        self.focused = focused;
        ctx.request_repaint_after(Duration::from_secs(1));
        let t = self.sh.tokens();

        egui::SidePanel::left("nav")
            .exact_width(190.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(t.nav).inner_margin(egui::Margin::symmetric(10, 16)))
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("LConnect").size(18.0).strong().color(t.text_strong));
                ui.add_space(14.0);
                for (p, name) in PAGES {
                    let sel = self.page == p;
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::click());
                    let fill = if sel {
                        t.nav_selected
                    } else if resp.hovered() {
                        t.button_hover
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, egui::CornerRadius::same(8), fill);
                    let color = if sel { t.text_strong } else { t.text };
                    ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), color);
                    if resp.clicked() {
                        self.page = p;
                    }
                    ui.add_space(2.0);
                }
            });

        egui::TopBottomPanel::bottom("statusbar").frame(egui::Frame::new().fill(t.window).inner_margin(egui::Margin::symmetric(16, 4))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.sh.pending_apply {
                    ui.spinner();
                    ui.label(egui::RichText::new("Applying…").color(t.muted));
                } else if let Some((msg, at)) = &self.sh.toast {
                    if at.elapsed() < Duration::from_millis(2500) {
                        ui.label(egui::RichText::new(msg).color(t.muted));
                        ctx.request_repaint_after(Duration::from_millis(300));
                    }
                }
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.window).inner_margin(egui::Margin::symmetric(28, 18))).show(ctx, |ui| {
            if let Some((msg, can_start)) = self.banner.clone() {
                egui::Frame::new()
                    .fill(t.banner_bg)
                    .stroke(egui::Stroke::new(1.0_f32, t.banner_border))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if can_start && widgets::button(ui, "Start daemon").clicked() {
                                self.sh.start_daemon();
                            }
                            ui.add(egui::Label::new(egui::RichText::new(msg).color(t.banner_text)).wrap());
                        });
                    });
                ui.add_space(10.0);
            }
            let title = PAGES.iter().find(|(p, _)| *p == self.page).map(|(_, n)| *n).unwrap_or("");
            widgets::h1(ui, &t, title);
            ui.add_space(8.0);
            egui::ScrollArea::vertical().drag_to_scroll(false).auto_shrink([false, false]).show(ui, |ui| {
                match self.page {
                    Page::Overview => pages::overview(ui, &mut self.sh, &t),
                    Page::Cooling => self.cooling.ui(ui, &mut self.sh, &t),
                    Page::Lighting => self.lighting.ui(ui, &mut self.sh, &t),
                    Page::Screens => self.screens.ui(ui, &mut self.sh, &t),
                    Page::RamCooler => self.mc3.ui(ui, &mut self.sh, &t),
                    Page::Settings => self.settings.ui(ui, &mut self.sh, &t),
                }
                ui.add_space(16.0);
            });
        });

        if let Some((title, text)) = self.sh.message.clone() {
            let mut open = true;
            egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).open(&mut open).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.add(egui::Label::new(text).wrap());
                ui.add_space(8.0);
                if ui.button("OK").clicked() {
                    self.sh.message = None;
                }
            });
            if !open {
                self.sh.message = None;
            }
        }
    }
}

/// egui's own font lacks some symbols the app uses (→, ≈, ⚠); add the system sans font as a fallback.
fn install_fonts(ctx: &egui::Context) {
    let Some(data) = crate::draw::font_path_uncached(false, false, "").and_then(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("system-sans".into(), std::sync::Arc::new(egui::FontData::from_owned(data)));
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("system-sans".into());
    }
    ctx.set_fonts(fonts);
}

/// The app icon (packaging/lconnect.svg), drawn with tiny-skia so no image file is needed.
fn icon() -> Option<egui::IconData> {
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke as SkStroke, Transform};
    let k = 2.0f32; // 64 -> 128 px
    let mut pm = Pixmap::new(128, 128)?;
    let paint = |r: u8, g: u8, b: u8, a: f32| {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba8(r, g, b, (a * 255.0) as u8));
        p.anti_alias = true;
        p
    };
    let rr = {
        let (w, r) = (64.0 * k, 14.0 * k);
        let mut pb = PathBuilder::new();
        pb.move_to(r, 0.0);
        pb.line_to(w - r, 0.0);
        pb.quad_to(w, 0.0, w, r);
        pb.line_to(w, w - r);
        pb.quad_to(w, w, w - r, w);
        pb.line_to(r, w);
        pb.quad_to(0.0, w, 0.0, w - r);
        pb.line_to(0.0, r);
        pb.quad_to(0.0, 0.0, r, 0.0);
        pb.close();
        pb.finish()?
    };
    pm.fill_path(&rr, &paint(0x0d, 0x11, 0x17, 1.0), FillRule::Winding, Transform::identity(), None);
    let ring = PathBuilder::from_circle(32.0 * k, 32.0 * k, 20.0 * k)?;
    let st = SkStroke { width: 5.0 * k, ..Default::default() };
    pm.stroke_path(&ring, &paint(0, 0xd1, 0xff, 1.0), &st, Transform::identity(), None);
    // three wedges of radius 18 between the given angles (degrees, clockwise from 12 o'clock)
    for (a0, a1, alpha) in [(0.0f32, 56.3f32, 0.9f32), (121.0, 186.4, 0.6), (237.0, 303.0, 0.35)] {
        let mut pb = PathBuilder::new();
        pb.move_to(32.0 * k, 32.0 * k);
        let steps = 16;
        for i in 0..=steps {
            let a = (a0 + (a1 - a0) * i as f32 / steps as f32).to_radians();
            pb.line_to((32.0 + 18.0 * a.sin()) * k, (32.0 - 18.0 * a.cos()) * k);
        }
        pb.close();
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(0, 0xd1, 0xff, alpha), FillRule::Winding, Transform::identity(), None);
        }
    }
    let dot = PathBuilder::from_circle(32.0 * k, 32.0 * k, 5.0 * k)?;
    pm.fill_path(&dot, &paint(255, 255, 255, 1.0), FillRule::Winding, Transform::identity(), None);
    // tiny-skia stores premultiplied RGBA; egui wants straight alpha
    let rgba = pm.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect();
    Some(egui::IconData { width: 128, height: 128, rgba })
}

pub fn run() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default().with_title("LConnect").with_app_id("lconnect").with_inner_size([1180.0, 820.0]).with_min_inner_size([900.0, 600.0]);
    if let Some(i) = icon() {
        viewport = viewport.with_icon(i);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("LConnect", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
