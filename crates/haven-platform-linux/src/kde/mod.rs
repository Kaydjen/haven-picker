//! The parts that only KDE offers.

mod codes;
mod desk;
mod foreground;
mod games;
mod globals;
mod hotkeys;
mod input;
mod qtkeys;
mod selection;
mod terminal;
pub(crate) mod windows;

pub(crate) use desk::Desk;
pub use foreground::KdeForeground;
pub(crate) use foreground::front_info;
pub(crate) use globals::animations;
pub use hotkeys::KdeHotkeys;
pub use input::KdeInjector;
pub use selection::LinuxSelection;
