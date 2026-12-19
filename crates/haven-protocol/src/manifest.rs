//! `plugin.toml` manifest types. Parsing the TOML text is done by the host (this crate has no
//! TOML dependency); actions travel as JSON values in the shared `ActionSpec` shape.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host_api::Capability;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// Resident process speaking JSON-RPC over stdio.
    Rpc,
    /// Manifest only: actions and an optional one-shot search command, no resident process.
    Declarative,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub protocol_version: u32,
    #[serde(default)]
    pub min_host_version: Option<String>,
    pub kind: PluginKind,
    /// Search scope keyword (`kw ` + text).
    #[serde(default)]
    pub keyword: Option<String>,
    /// Spawn at startup; default: true if the plugin serves search.
    #[serde(default)]
    pub prestart: Option<bool>,
    #[serde(default)]
    pub keep_open_on_blur: bool,
    /// Host API groups the plugin asks for; the user may restrict them.
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub rpc: Option<RpcSection>,
    #[serde(default)]
    pub actions: Vec<ManifestAction>,
    #[serde(default)]
    pub search: Option<SearchSection>,
    #[serde(default)]
    pub settings: Vec<SettingSpec>,
    #[serde(default)]
    pub deadlines: Option<DeadlineOverrides>,
}

impl Manifest {
    pub fn prestart(&self) -> bool {
        self.prestart.unwrap_or_else(|| self.search.is_some())
    }
}

/// How to start an rpc plugin. `[rpc.windows]` / `[rpc.linux]` override the base values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RpcSection {
    #[serde(default)]
    pub exe: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub windows: Option<RpcOverride>,
    #[serde(default)]
    pub linux: Option<RpcOverride>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RpcOverride {
    #[serde(default)]
    pub exe: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

impl RpcSection {
    /// Executable and arguments for the given OS table (`"windows"` or `"linux"`).
    pub fn resolve(&self, os: &str) -> Option<(String, Vec<String>)> {
        let over = match os {
            "windows" => self.windows.as_ref(),
            "linux" => self.linux.as_ref(),
            _ => None,
        };
        let exe = over.and_then(|o| o.exe.clone()).or_else(|| self.exe.clone())?;
        let args = over.and_then(|o| o.args.clone()).unwrap_or_else(|| self.args.clone());
        Some((exe, args))
    }
}

/// A declared action: slots can reference it without any IPC at open time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub glyph: Option<String>,
    /// An `ActionSpec` as JSON; absent means `{type = "plugin", action = <id>}`.
    #[serde(default)]
    pub action: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SearchSection {
    /// Pop-launcher style routing pattern.
    #[serde(default)]
    pub regex: Option<String>,
    /// Only this plugin answers when the keyword matches.
    #[serde(default)]
    pub isolate: bool,
    /// Declarative one-shot command printing JSON lines; `{query}` is expanded per argument.
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingType {
    String,
    Bool,
    Int,
    Number,
}

/// One entry of the settings schema; values live in `config.toml` under `[plugins.<id>]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingSpec {
    pub key: String,
    #[serde(rename = "type")]
    pub ty: SettingType,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub label: Option<String>,
}

/// Per-plugin deadline overrides in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadlineOverrides {
    #[serde(default)]
    pub first_initialize_ms: Option<u64>,
    #[serde(default)]
    pub initialize_ms: Option<u64>,
    #[serde(default)]
    pub invoke_ms: Option<u64>,
    #[serde(default)]
    pub search_ms: Option<u64>,
    #[serde(default)]
    pub kill_grace_ms: Option<u64>,
}

/// Bounds of the overrides in milliseconds (`min`, `max`): a value outside is moved to the
/// nearest bound, so a typo cannot make a plugin unusable or hang the menu for minutes.
pub const INITIALIZE_BOUNDS_MS: (u64, u64) = (500, 120_000);
pub const INVOKE_BOUNDS_MS: (u64, u64) = (200, 120_000);
pub const SEARCH_BOUNDS_MS: (u64, u64) = (100, 30_000);
pub const KILL_GRACE_BOUNDS_MS: (u64, u64) = (50, 10_000);

impl DeadlineOverrides {
    /// The same overrides with every value moved into its bounds.
    #[must_use]
    pub fn clamped(self) -> Self {
        let fit = |v: Option<u64>, (lo, hi): (u64, u64)| v.map(|v| v.clamp(lo, hi));
        Self {
            first_initialize_ms: fit(self.first_initialize_ms, INITIALIZE_BOUNDS_MS),
            initialize_ms: fit(self.initialize_ms, INITIALIZE_BOUNDS_MS),
            invoke_ms: fit(self.invoke_ms, INVOKE_BOUNDS_MS),
            search_ms: fit(self.search_ms, SEARCH_BOUNDS_MS),
            kill_grace_ms: fit(self.kill_grace_ms, KILL_GRACE_BOUNDS_MS),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const FULL: &str = r#"
id = "demo"
name = "Demo"
version = "0.1.0"
protocol_version = 0
min_host_version = "0.1.0"
kind = "rpc"
keyword = "d"
prestart = false
capabilities = ["toast", "card"]

[rpc]
exe = "demo"
args = ["--x"]

[rpc.windows]
exe = "demo.exe"

[[actions]]
id = "hello"
label = "Hello"
glyph = "H"
action = { type = "plugin", plugin = "demo", action = "hello" }

[search]
regex = "^d "
isolate = true

[[settings]]
key = "greeting"
type = "string"
default = "hi"
label = "Greeting"

[deadlines]
invoke_ms = 2000
"#;

    #[test]
    fn deadline_overrides_are_moved_into_their_bounds() {
        let o = DeadlineOverrides {
            first_initialize_ms: Some(1),
            initialize_ms: Some(10_000_000),
            invoke_ms: Some(2000),
            search_ms: Some(0),
            kill_grace_ms: None,
        }
        .clamped();
        assert_eq!(o.first_initialize_ms, Some(500));
        assert_eq!(o.initialize_ms, Some(120_000));
        assert_eq!(o.invoke_ms, Some(2000));
        assert_eq!(o.search_ms, Some(100));
        assert_eq!(o.kill_grace_ms, None);
    }

    #[test]
    fn full_manifest_parses_and_round_trips() {
        let m: Manifest = toml::from_str(FULL).expect("parse");
        assert_eq!(m.id, "demo");
        assert_eq!(m.kind, PluginKind::Rpc);
        assert_eq!(m.capabilities, vec![Capability::Toast, Capability::Card]);
        assert_eq!(m.settings[0].ty, SettingType::String);
        assert_eq!(m.settings[0].default, Some(json!("hi")));
        assert_eq!(m.actions[0].action.as_ref().expect("action")["type"], "plugin");
        assert_eq!(m.deadlines.expect("deadlines").invoke_ms, Some(2000));
        assert!(!m.prestart());
        let rpc = m.rpc.as_ref().expect("rpc");
        assert_eq!(rpc.resolve("windows"), Some(("demo.exe".into(), vec!["--x".into()])));
        assert_eq!(rpc.resolve("linux"), Some(("demo".into(), vec!["--x".into()])));
        let j = serde_json::to_string(&m).expect("ser");
        assert_eq!(serde_json::from_str::<Manifest>(&j).expect("de"), m);
    }

    #[test]
    fn minimal_declarative_manifest() {
        let m: Manifest = toml::from_str(
            "id='a'\nname='A'\nversion='1'\nprotocol_version=0\nkind='declarative'\n",
        )
        .expect("parse");
        assert_eq!(m.kind, PluginKind::Declarative);
        assert!(m.actions.is_empty() && m.rpc.is_none());
        assert!(!m.prestart());
    }
}
