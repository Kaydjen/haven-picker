//! Test helpers: fake platform, scripted clock, fake plugin, headless render.

pub mod fake_plugin;
pub mod fixtures;
pub mod sim;

pub use fixtures::{CapsExt, caps_matrix, each_caps, std_config, std_monitor};
pub use sim::Sim;
