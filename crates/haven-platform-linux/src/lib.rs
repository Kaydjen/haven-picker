//! Linux implementation of the platform traits, for now for KDE Plasma on Wayland. What only
//! KDE offers is under `kde`, so another desktop replaces only those parts.
//!
//! All surfaces belong to one Wayland thread (see `wayland`); adapters talk to it through a
//! command channel and post `PlatformEvent`s to the `Sink` they got from `attach`.
#![cfg(target_os = "linux")]

pub mod kde;
pub mod layout;

mod canvas;
mod claims;
mod clipboard;
mod clock;
mod cursor;
mod displays;
mod env;
mod events;
mod filepicker;
mod finder;
mod hubmouse;
mod keyboard;
mod keys;
mod launcher;
mod mouse;
mod overlay;
mod panel;
mod pin_input;
mod pinned;
mod platform;
mod pointer;
mod protocol;
mod scene;
mod tray;
mod vsync;
mod wayland;

pub use clipboard::LinuxClipboard;
pub use clock::MonotonicClock;
pub use cursor::LinuxCursor;
pub use displays::LinuxDisplays;
pub use env::LinuxEnvWatch;
pub use filepicker::choose_program;
pub use finder::LinuxExeFinder;
pub use kde::LinuxSelection;
pub use keyboard::LinuxKeyCapture;
pub use launcher::LinuxLauncher;
pub use mouse::LinuxMouseHook;
pub use overlay::LinuxOverlay;
pub use pinned::LinuxPinned;
pub use platform::{LinuxInfo, LinuxPlatform, system_animations};
pub use pointer::LinuxPointer;
pub use tray::{LinuxTray, icons_changed, notify_user};
pub use vsync::LinuxVsync;
pub use wayland::{THREAD_NAME, WaylandThread};
