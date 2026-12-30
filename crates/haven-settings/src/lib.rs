//! `haven settings`: the window over `config.toml`. It runs in a process of its own; nothing
//! else of haven starts the windowing toolkit.

mod doc;
mod editor_wheel;
mod entries;
mod host;
mod icons;
mod menus;
pub mod model;
mod preview;
mod recorder;
#[cfg(target_os = "linux")]
mod raise;
pub mod single;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_menus;
mod view;
mod window;

use std::path::PathBuf;

pub use doc::{Doc, Mistake, Refused, Written};
pub use host::{Host, ProgramPicker};
pub use state::{App, PreviewSpec, UiEvent};
pub use editor_wheel::EditShot;
pub use view::{
    Banner, Control, Item, ItemKind, Line, MenuHead, Page, PreviewKind, Reference, View,
};
pub use window::{RunError, run};

/// What a start of the window needs.
#[derive(Debug, Clone)]
pub struct Options {
    /// The folder of `config.toml`.
    pub config_dir: PathBuf,
    /// The name of the instance, as its pipe is named.
    pub instance: String,
    /// The page asked for.
    pub page: Option<Page>,
}

/// The file names of the programs that have a window; empty where the system does not tell.
pub fn open_programs() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        raise::open_programs()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// The file in `state` where a window that could not start says why; the haven that started it
/// has no other way to hear it.
pub const FAILURE_FILE: &str = "settings-error.txt";
