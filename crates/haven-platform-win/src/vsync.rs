//! Waits for the next vertical blank of the desktop compositor.

use std::time::{Duration, Instant};

use windows_sys::Win32::Graphics::Dwm::DwmFlush;

/// Blocks until the next compositor frame and returns how long that took. `DwmFlush` returns at
/// once when composition is off or the session is locked; the caller then sleeps instead of
/// spinning (the early-return guard).
pub fn vsync_wait() -> Duration {
    let t = Instant::now();
    // SAFETY: plain call without arguments.
    unsafe { DwmFlush() };
    t.elapsed()
}
