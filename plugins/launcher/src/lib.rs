//! Bundled app launcher plugin: indexes programs and answers `search.query` with ranked rows.

pub mod bincount;
pub mod cache;
pub mod engine;
pub mod index;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod matching;
pub mod model;
pub mod recycle;
pub mod stats;
pub mod text;

// The Windows modules call the shell, the registry and WinRT directly (no safe wrapper exists),
// so they opt out of the workspace `unsafe_code` ban; every unsafe block says why it is sound.
#[cfg(windows)]
#[allow(unsafe_code, clippy::borrow_as_ptr, clippy::cast_possible_wrap)]
pub mod icons;
#[cfg(windows)]
#[allow(unsafe_code, clippy::borrow_as_ptr, clippy::cast_possible_wrap)]
pub mod platform;
#[cfg(windows)]
#[allow(unsafe_code, clippy::borrow_as_ptr, clippy::cast_possible_wrap)]
pub mod watch;

pub fn log_warn(message: &str) {
    haven_plugin_sdk::log_stderr(haven_plugin_sdk::protocol::host_api::LogLevel::Warn, message);
}

pub fn log_info(message: &str) {
    haven_plugin_sdk::log_stderr(haven_plugin_sdk::protocol::host_api::LogLevel::Info, message);
}
