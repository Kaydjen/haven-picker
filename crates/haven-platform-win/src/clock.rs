//! Monotonic stamps from the performance counter.

use haven_api::{Clock, Stamp};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// Counter ticks to milliseconds, exact for any 64-bit counter.
pub fn qpc_to_ms(count: i64, freq: i64) -> u64 {
    if freq <= 0 || count <= 0 {
        return 0;
    }
    let ms = i128::from(count) * 1000 / i128::from(freq);
    u64::try_from(ms).unwrap_or(u64::MAX)
}

/// `QueryPerformanceCounter` as a `Clock`; the origin is system start, shared by all processes.
#[derive(Debug)]
pub struct QpcClock {
    freq: i64,
}

impl QpcClock {
    pub fn new() -> Self {
        let mut f = 0i64;
        // SAFETY: `f` is a valid out pointer.
        unsafe { QueryPerformanceFrequency(&raw mut f) };
        Self { freq: f.max(1) }
    }
}

impl Default for QpcClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for QpcClock {
    fn now(&self) -> Stamp {
        let mut c = 0i64;
        // SAFETY: `c` is a valid out pointer.
        unsafe { QueryPerformanceCounter(&raw mut c) };
        Stamp(qpc_to_ms(c, self.freq))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_ticks() {
        assert_eq!(qpc_to_ms(10_000_000, 10_000_000), 1000);
        assert_eq!(qpc_to_ms(15_000, 10_000_000), 1);
        assert_eq!(qpc_to_ms(i64::MAX, 10_000_000), 922_337_203_685_477);
        assert_eq!(qpc_to_ms(5, 0), 0);
        assert_eq!(qpc_to_ms(-5, 10), 0);
    }

    #[test]
    fn clock_does_not_go_back() {
        let c = QpcClock::new();
        let a = c.now();
        std::thread::sleep(std::time::Duration::from_millis(3));
        let b = c.now();
        assert!(b >= a);
        assert!(b.since(a) >= 2);
    }
}
