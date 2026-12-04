//! The two vocabularies of the core: `Msg` in (everything that can happen) and `Effect` out
//! (everything the core asks the outside to do). No logic lives here.

use std::sync::Arc;

use haven_api::action::RunAction;
use haven_api::{
    CliCommand, Config, HookCmd, HotkeySet, InjectRequest, Issue, LogEntry, OverlayCmd,
    PlatformEvent, PointerCmd, RequestId, Stamp, TimerFired, TimerId, TimerSpec, Toast, TrayStatus,
    View,
};

/// Stands in for `haven_protocol::HostEvent` (plugin process facts: ready, exited, response,
/// error, search items, host calls). The plugin step replaces it with the protocol type.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginMsgPlaceholder;

/// Stands in for the plugin effects (spawn, call, cancel, kill, sync); filled by the plugin step.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginEffectPlaceholder;

/// Result of `Effect::ReadSelection`, posted by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionDone {
    pub request: RequestId,
    /// The selected text, or the reason it could not be read.
    pub result: Result<String, String>,
    pub at: Stamp,
}

/// Everything the owner thread feeds into `update`.
#[derive(Debug, Clone)]
pub enum Msg {
    /// Hotkey, pointer, key, focus, environment, tray, UI clicks, done/failed, thread death.
    Platform(PlatformEvent),
    Timer(TimerFired),
    /// A plugin process fact, from the plugin reader thread.
    Plugin(PluginMsgPlaceholder),
    /// A parsed configuration (or the issues that rejected it).
    Config(Result<Arc<Config>, Vec<Issue>>),
    /// A command from the CLI pipe.
    Command {
        command: CliCommand,
        at: Stamp,
    },
    Selection(SelectionDone),
}

impl Msg {
    /// The producer's stamp, when the message has one.
    pub fn at(&self) -> Option<Stamp> {
        match self {
            Self::Platform(e) => Some(e.at()),
            Self::Timer(t) => Some(t.at),
            Self::Command { at, .. } => Some(*at),
            Self::Selection(s) => Some(s.at),
            Self::Plugin(_) | Self::Config(_) => None,
        }
    }
}

/// Everything `update` asks the outside to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Latest-wins frame request for the render thread.
    Present(Box<View>),
    Overlay(OverlayCmd),
    Hook(HookCmd),
    Pointer(PointerCmd),
    SetHotkeys(HotkeySet),
    SetTimer(TimerSpec),
    CancelTimer(TimerId),
    Plugin(PluginEffectPlaceholder),
    /// Worker: start a program.
    Run(RunAction),
    /// Worker: open a file, folder or URL.
    Open(String),
    /// Worker: inject keys or text once the menu chord is up.
    Inject(InjectRequest),
    /// Worker: read the selection (the answer is `Msg::Selection`).
    ReadSelection(RequestId),
    Toast(Toast),
    Tray(TrayStatus),
    Log(LogEntry),
}
