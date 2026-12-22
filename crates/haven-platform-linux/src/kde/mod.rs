//! The parts that only KDE offers.

mod foreground;
mod hotkeys;
mod input;
mod qtkeys;
pub(crate) mod windows;

pub use foreground::KdeForeground;
pub use hotkeys::KdeHotkeys;
pub use input::KdeInjector;
