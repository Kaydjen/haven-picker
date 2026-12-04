#![allow(clippy::unwrap_used, clippy::cast_possible_wrap, clippy::assert_is_empty)]
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use haven_api::{PlatformEvent, Sink};

/// Collects what an adapter posts.
pub struct ChannelSink(std::sync::Mutex<Sender<PlatformEvent>>);

impl Sink for ChannelSink {
    fn post(&self, event: PlatformEvent) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

pub fn sink() -> (Arc<ChannelSink>, Receiver<PlatformEvent>) {
    let (tx, rx) = channel();
    (Arc::new(ChannelSink(std::sync::Mutex::new(tx))), rx)
}

/// Waits for an event that `pick` accepts.
pub fn wait_for<T>(
    rx: &Receiver<PlatformEvent>,
    ms: u64,
    mut pick: impl FnMut(&PlatformEvent) -> Option<T>,
) -> Option<T> {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        match rx.recv_timeout(left) {
            Ok(e) => {
                if let Some(v) = pick(&e) {
                    return Some(v);
                }
            }
            Err(_) => return None,
        }
    }
}

/// Average `DwmFlush` period over 10 calls in ms; the visible tests stop when it is above 25.
pub fn dwm_period_ms() -> f64 {
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;
    // SAFETY: plain calls.
    unsafe {
        DwmFlush();
        let t = Instant::now();
        for _ in 0..10 {
            DwmFlush();
        }
        t.elapsed().as_secs_f64() * 100.0
    }
}

pub fn assert_dwm_healthy() {
    let p = dwm_period_ms();
    assert!(p <= 25.0, "DWM unhealthy: DwmFlush period {p:.1} ms");
}
