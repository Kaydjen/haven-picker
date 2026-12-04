//! Built-in texts: the starter `config.toml` written on first run, the reference of every
//! setting and the last-resort menu.

use haven_api::{Config, Os};

/// Contents of the `config.toml` written once, on first run.
pub const STARTER_CONFIG_TOML: &str = include_str!("starter-config.toml");

/// Contents of `config-reference.toml`: every setting with its default and an explanation. The
/// single source of the documentation of the configuration; written at every start.
pub const CONFIG_REFERENCE_TOML: &str = include_str!("config-reference.toml");

const FALLBACK_TOML: &str = include_str!("fallback-config.toml");

/// Menu used when neither `config.toml` nor the last good copy can be loaded: settings, reload,
/// search, quit.
pub fn builtin_default() -> Config {
    crate::parse(FALLBACK_TOML, Os::current())
        .map(|p| p.config)
        .unwrap_or_default()
}
