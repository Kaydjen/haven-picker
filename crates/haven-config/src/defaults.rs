//! Built-in defaults: the commented file written on first run and the last-resort menu.

use haven_api::{Config, Os};

/// Contents of the `config.toml` written on first run.
pub const DEFAULT_CONFIG_TOML: &str = include_str!("default-config.toml");

const FALLBACK_TOML: &str = include_str!("fallback-config.toml");

/// Menu used when neither `config.toml` nor the last good copy can be loaded: settings, reload,
/// search, quit.
pub fn builtin_default() -> Config {
    crate::parse(FALLBACK_TOML, Os::current())
        .map(|p| p.config)
        .unwrap_or_default()
}
