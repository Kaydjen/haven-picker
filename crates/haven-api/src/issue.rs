//! Diagnostics produced while loading configuration.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// What an issue is about. File-level scope means the whole file is rejected (when the severity is
/// error); menu and slot scope mean only that item is dimmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "level", rename_all = "lowercase")]
pub enum Scope {
    File,
    Menu { menu: String },
    Slot { menu: String, slot: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    Syntax,
    Type,
    Version,
    Range,
    Semantic,
    UnknownKey,
    BatPlaceholder,
    MissingVariant,
    /// A `run` program was not found on this system; the slot is dim.
    MissingProgram,
    Duplicate,
    Io,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub severity: Severity,
    pub kind: IssueKind,
    pub scope: Scope,
    /// Dotted key path, e.g. `menus.main.slots[2].weight`. Empty when not applicable.
    pub path: String,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl Issue {
    pub fn new(
        severity: Severity,
        kind: IssueKind,
        scope: Scope,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            kind,
            scope,
            path: path.into(),
            message: message.into(),
            line: None,
            column: None,
        }
    }

    pub fn error(
        kind: IssueKind,
        scope: Scope,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::new(Severity::Error, kind, scope, path, message)
    }

    pub fn warning(
        kind: IssueKind,
        scope: Scope,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::new(Severity::Warning, kind, scope, path, message)
    }

    pub fn at(mut self, line: u32, column: u32) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}")?;
        if !self.path.is_empty() {
            write!(f, " {}", self.path)?;
        }
        if let Some(line) = self.line {
            write!(f, " (line {line}")?;
            if let Some(col) = self.column {
                write!(f, ", column {col}")?;
            }
            write!(f, ")")?;
        }
        write!(f, ": {}", self.message)
    }
}
