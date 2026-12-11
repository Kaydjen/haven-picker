//! Test helpers: fake platform, scripted clock, fake plugin, headless render.

pub mod fake_platform;
pub mod fake_plugin;
pub mod fixtures;
pub mod sim;

pub use fake_platform::{Call, FakePlatform};
pub use fixtures::{CapsExt, caps_matrix, each_caps, std_config, std_monitor};
pub use sim::{CTRL, CTRL_SHIFT, Sim};
