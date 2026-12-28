//! Action specifications: what a slot does. One shape for config slots, plugin manifests and
//! plugin replies.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Slot;
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActionSpec {
    Run(RunAction),
    Open {
        target: String,
    },
    Keys {
        keys: String,
    },
    Text {
        text: String,
    },
    Chain {
        steps: Vec<ActionSpec>,
    },
    Submenu {
        items: Vec<Slot>,
    },
    Builtin {
        name: Builtin,
        #[serde(default)]
        scope: Option<String>,
    },
    Plugin {
        plugin: String,
        action: String,
        #[serde(default)]
        params: BTreeMap<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunAction {
    pub exe: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub window: Option<WindowMode>,
    #[serde(default)]
    pub elevate: bool,
    #[serde(default)]
    pub if_running: Option<IfRunning>,
    #[serde(default)]
    pub wait: bool,
    #[serde(default)]
    pub detach: bool,
    #[serde(default)]
    pub shell: Option<ShellKind>,
    #[serde(default)]
    pub stdout: Option<StdoutMode>,
}

impl RunAction {
    /// haven follows this program until it ends.
    pub fn is_waited_for(&self) -> bool {
        self.wait && !self.elevate && !self.detach
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Normal,
    Minimized,
    Maximized,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfRunning {
    Focus,
    New,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    Cmd,
    Sh,
    Pwsh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StdoutMode {
    Nothing,
    Copy,
    Paste,
    Toast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    Settings,
    /// Opens `config-reference.toml`, the list of every setting.
    ConfigReference,
    Reload,
    ShowLog,
    Quit,
    Search,
    Back,
}
