//! Deadlines of the plugin conversation (design 6.4) and the host limits.

use std::time::Duration;

use haven_protocol::DeadlineOverrides;

/// Per-plugin deadlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadlines {
    /// `initialize` at the first start of a plugin (a miss is not a crash).
    pub first_initialize: Duration,
    /// `initialize` at a restart.
    pub initialize: Duration,
    /// `action.invoke` must be accepted within this.
    pub invoke: Duration,
    /// `search.query` soft deadline; then results are dropped.
    pub search: Duration,
    /// Time between a cancel (or `exit`) and the kill.
    pub kill_grace: Duration,
}

impl Default for Deadlines {
    fn default() -> Self {
        Self {
            first_initialize: Duration::from_secs(15),
            initialize: Duration::from_secs(5),
            invoke: Duration::from_secs(10),
            search: Duration::from_millis(1500),
            kill_grace: Duration::from_millis(500),
        }
    }
}

impl Deadlines {
    pub fn with_overrides(mut self, o: &DeadlineOverrides) -> Self {
        let ms = Duration::from_millis;
        let o = o.clamped();
        if let Some(v) = o.first_initialize_ms {
            self.first_initialize = ms(v);
        }
        if let Some(v) = o.initialize_ms {
            self.initialize = ms(v);
        }
        if let Some(v) = o.invoke_ms {
            self.invoke = ms(v);
        }
        if let Some(v) = o.search_ms {
            self.search = ms(v);
        }
        if let Some(v) = o.kill_grace_ms {
            self.kill_grace = ms(v);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_design() {
        let d = Deadlines::default();
        assert_eq!(d.first_initialize, Duration::from_secs(15));
        assert_eq!(d.initialize, Duration::from_secs(5));
        assert_eq!(d.invoke, Duration::from_secs(10));
        assert_eq!(d.search, Duration::from_millis(1500));
        assert_eq!(d.kill_grace, Duration::from_millis(500));
    }

    #[test]
    fn overrides_apply() {
        let d = Deadlines::default()
            .with_overrides(&DeadlineOverrides { invoke_ms: Some(2000), ..Default::default() });
        assert_eq!(d.invoke, Duration::from_millis(2000));
        assert_eq!(d.search, Duration::from_millis(1500));
    }

    #[test]
    fn overrides_stay_inside_the_bounds() {
        let d = Deadlines::default()
            .with_overrides(&DeadlineOverrides { invoke_ms: Some(1), ..Default::default() });
        assert_eq!(d.invoke, Duration::from_millis(200));
    }
}
