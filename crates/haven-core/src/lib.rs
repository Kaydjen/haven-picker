//! Pure menu state machine, geometry, search model and plugin supervisor state.
//!
//! `update(&mut State, Msg) -> Vec<Effect>` reads no clock, does no IO and starts no thread; the
//! owner thread stamps every message and executes every effect.

pub mod field;
pub mod geom;
pub mod menu;
pub mod msg;
mod player;
pub mod plugins;
pub mod resolve;
pub mod search;
pub mod state;
pub mod text;

pub use msg::{
    ClipboardDone, Context, Effect, HubCommand, Msg, PluginCall, PluginEffectPlaceholder, PluginFact,
    PluginMsgPlaceholder, PluginSearchItem, RunEnded, SelectionDone,
    WaitedRun,
};
pub use plugins::{PluginDeadlines, PluginState};
pub use state::{MenuMode, State, update};
