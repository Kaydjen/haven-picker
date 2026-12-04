//! Operating system identifier used for per-OS variants and directory resolution.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Windows,
    Linux,
    Other,
}

impl Os {
    /// The OS this process runs on (decided at run time, no `cfg`).
    pub fn current() -> Self {
        Self::from_name(std::env::consts::OS)
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }

    /// Key of the per-OS override table in config files.
    pub fn key(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }

    /// Keys of all per-OS override tables that exist in the file format.
    pub const OVERRIDE_KEYS: [&'static str; 3] = ["windows", "linux", "macos"];
}
