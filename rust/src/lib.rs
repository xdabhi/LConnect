//! LConnect: control Lian Li wireless fans, HydroShift II LCD AIOs, the 8.8" LED ring
//! and the Thermalright MC-3 RAM cooler on Linux.

pub mod config;
pub mod devices;
pub mod draw;
pub mod effects;
pub mod fan_groups;
#[cfg(feature = "gui")]
pub mod gui;
pub mod ids;
pub mod ipc;
pub mod layout;
pub mod openrgb;
pub mod proto;
pub mod render;
pub mod sensors;
pub mod service;
pub mod usbio;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
