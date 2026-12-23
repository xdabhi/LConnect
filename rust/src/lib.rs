//! LConnect: control Lian Li wireless fans, HydroShift II LCD AIOs, the 8.8" LED ring
//! the Thermalright MC-3 RAM cooler and NZXT board lighting on Linux and Windows.

pub mod config;
pub mod devices;
pub mod draw;
pub mod effects;
pub mod fan_groups;
#[cfg(feature = "gui")]
pub mod gui;
pub mod hidwin;
pub mod ids;
pub mod ipc;
pub mod layout;
pub mod lcfx;
pub mod openrgb;
pub mod pawnio;
pub mod platform;
pub mod proto;
pub mod render;
pub mod sensors;
pub mod service;
#[cfg(windows)]
pub mod tray;
pub mod usbio;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
