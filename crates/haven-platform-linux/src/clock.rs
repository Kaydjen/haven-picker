//! Monotonic stamps from `CLOCK_MONOTONIC`.

use haven_api::{Clock, Stamp};
use rustix::time::{ClockId, clock_gettime};

/// The origin is system start, shared by all processes.
#[derive(Debug, Default)]
pub struct MonotonicClock;

impl Clock for MonotonicClock {
    fn now(&self) -> Stamp {
        let t = clock_gettime(ClockId::Monotonic);
        let seconds = u64::try_from(t.tv_sec).unwrap_or(0);
        let millis = u64::try_from(t.tv_nsec).unwrap_or(0) / 1_000_000;
        Stamp(seconds.saturating_mul(1000).saturating_add(millis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_milliseconds_forwards() {
        let a = MonotonicClock.now();
        std::thread::sleep(std::time::Duration::from_millis(3));
        assert!(MonotonicClock.now().since(a) >= 2);
    }
}
