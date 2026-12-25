//! What the window asks of the haven around it. `haven` implements it over the pipe of the
//! running process; the tests use a stand-in.

use std::path::Path;

use serde_json::Value;

pub trait Host: Send {
    /// The `state` answer of a running haven; `None` when none answers.
    fn state(&self) -> Option<Value>;
    /// Asks a running haven to read the file again.
    fn reload(&self);
    fn restart_plugin(&self, id: &str) -> Result<(), String>;
    /// Whether haven starts at sign-in; `None` where the window cannot tell.
    fn autostart(&self) -> Option<bool>;
    fn set_autostart(&self, on: bool) -> Result<(), String>;
    /// Opens a file or folder with the program the system has for it.
    fn open(&self, path: &Path) -> Result<(), String>;
    /// File names of the programs that have a window, for "Add a program".
    fn programs(&self) -> Vec<String>;
    /// Asks a running haven to let go of its hotkeys for `seconds`, so that they can be
    /// recorded; 0 ends it.
    fn pause_hotkeys(&self, seconds: u64);
    /// What goes into Steam's launch options so that haven is closed while the game runs;
    /// `None` where that cannot be done.
    fn play_line(&self) -> Option<String>;
}

impl Host for Box<dyn Host> {
    fn state(&self) -> Option<Value> {
        (**self).state()
    }

    fn reload(&self) {
        (**self).reload();
    }

    fn restart_plugin(&self, id: &str) -> Result<(), String> {
        (**self).restart_plugin(id)
    }

    fn autostart(&self) -> Option<bool> {
        (**self).autostart()
    }

    fn set_autostart(&self, on: bool) -> Result<(), String> {
        (**self).set_autostart(on)
    }

    fn open(&self, path: &Path) -> Result<(), String> {
        (**self).open(path)
    }

    fn programs(&self) -> Vec<String> {
        (**self).programs()
    }

    fn pause_hotkeys(&self, seconds: u64) {
        (**self).pause_hotkeys(seconds);
    }

    fn play_line(&self) -> Option<String> {
        (**self).play_line()
    }
}
