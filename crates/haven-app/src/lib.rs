//! haven application: logging, single instance, pipe CLI and the runtime that wires the core,
//! the platform adapters, the renderers and the plugin host together.

pub mod app;
#[cfg(target_os = "linux")]
pub mod autostart;
pub mod backend;
mod editor;
pub mod error;
pub mod fieldstore;
pub mod guard;
#[cfg(target_os = "linux")]
pub mod guard_linux;
#[cfg(windows)]
pub mod guard_win;
pub mod inbox;
pub mod instance;
pub mod ipc;
pub mod logging;
pub mod owner;
pub mod pause;
#[cfg(any(windows, target_os = "linux"))]
pub mod play;
#[cfg(target_os = "linux")]
mod play_linux;
#[cfg(windows)]
mod play_win;
pub mod plugins;
pub mod render;
pub mod scheduler;
pub mod settings;
#[cfg(target_os = "linux")]
mod signals;
pub mod state;
#[cfg(target_os = "linux")]
pub mod vitals;
pub mod workers;
