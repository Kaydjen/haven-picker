//! Monotonic time stamps. Producers stamp every event; the core never reads a clock.

use serde::{Deserialize, Serialize};

/// Milliseconds on a monotonic clock shared by all producers (origin is arbitrary).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Stamp(pub u64);

impl Stamp {
    pub const fn from_ms(ms: u64) -> Self {
        Self(ms)
    }

    pub const fn ms(self) -> u64 {
        self.0
    }

    /// Milliseconds elapsed since `earlier`, zero when `earlier` is later (clock skew).
    pub fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    pub fn plus_ms(self, ms: u64) -> Self {
        Self(self.0.saturating_add(ms))
    }
}

/// Source of stamps; the platform implements it with QPC, tests with a scripted clock.
pub trait Clock: Send + Sync {
    fn now(&self) -> Stamp;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_saturates() {
        assert_eq!(Stamp(10).since(Stamp(4)), 6);
        assert_eq!(Stamp(4).since(Stamp(10)), 0);
        assert_eq!(Stamp(u64::MAX).plus_ms(5), Stamp(u64::MAX));
    }
}
