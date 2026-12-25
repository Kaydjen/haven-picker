//! The platform seam (design section 4). Every trait is object-safe and `Send + Sync`: methods
//! take `&self` (adapters keep their own interior state), and adapters that produce events get a
//! `Sink` from `attach` and only post `PlatformEvent`s, never call back into the core.

use std::fmt;
use std::sync::Arc;

use crate::action::RunAction;
use crate::config::PointerMode;
use crate::event::Sink;
use crate::field::FieldId;
use crate::geom::{MonitorInfo, Point, Rect};
use crate::ids::RequestId;
use crate::input::{Capabilities, ForegroundInfo, HotkeyBinding};
use crate::keyfilter::{FilterMode, KeyFilter};
use crate::payload::{BindingFailure, Inject, Placement, ToastKind, TrayStatus};
use crate::time::Clock;

/// Error of an adapter call. Adapters wrap their OS errors into it; none crosses the seam raw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformError {
    /// Short stable code (`not_supported`, `access_denied`, `os_error`, `timeout`...).
    pub kind: String,
    pub detail: String,
}

impl PlatformError {
    pub fn new(kind: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            detail: detail.into(),
        }
    }

    pub fn unsupported(what: &str) -> Self {
        Self::new("not_supported", what)
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for PlatformError {}

pub type PlatformResult<T> = Result<T, PlatformError>;

/// What the backend is and can do; read once at start (and after a display change).
pub trait PlatformInfo: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    fn clock(&self) -> Arc<dyn Clock>;
}

/// Global menu hotkeys; emits `PlatformEvent::Hotkey` (pressed and, if supported, released).
pub trait HotkeyHost: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    /// Replaces the whole registration. Returns the bindings that could not be registered (they
    /// are also reported as `Failure`s by the adapter when it wants a toast).
    fn set(&self, bindings: &[HotkeyBinding]) -> PlatformResult<Vec<BindingFailure>>;
}

/// Keyboard capture while a menu is open; emits `PlatformEvent::Key`.
pub trait KeyCapture: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    /// Starts capturing with this decision function and initial mode. Keys already down pass
    /// entirely; the menu hotkey chord always passes.
    fn arm(&self, filter: KeyFilter, mode: FilterMode) -> PlatformResult<()>;
    /// Changes the mode without reinstalling (an atomic flag the hook reads).
    fn set_mode(&self, mode: FilterMode);
    fn disarm(&self);
}

/// Pointer movement while a menu is open; emits `PlatformEvent::Pointer` (coalesced, ~2 ms).
pub trait PointerFeed: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    fn start(&self, mode: PointerMode) -> PlatformResult<()>;
    fn stop(&self);
    /// Current cursor position if the backend can tell (`Capabilities::cursor_position`).
    fn cursor_position(&self) -> Option<Point>;
}

/// Which overlay window a call is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// Wheel of a nesting level.
    Wheel(u8),
    /// Search field, rows, toast and card.
    Panel,
}

/// A premultiplied BGRA pixel buffer owned by the platform; the renderer draws into it.
pub struct PixelBuffer<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
    pub data: &'a mut [u8],
}

/// Overlay windows. Events: `PlatformEvent::FocusLost`.
pub trait Overlay: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    /// Shows (or moves) the wheel window of `placement.level` without taking focus.
    fn show(&self, placement: &Placement) -> PlatformResult<()>;
    fn hide(&self);
    /// Runs `draw` with the pixel buffer of `surface` (resized by the platform to what the
    /// last `show` asked for). Object-safe replacement for returning a borrowed buffer.
    fn with_buffer(
        &self,
        surface: Surface,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()>;
    /// Hands the buffer to the OS: `dirty` is the changed area (None = all), `alpha` the whole
    /// window opacity 0..=255 (used to fade trail wheels without redrawing).
    fn commit(&self, surface: Surface, dirty: Option<Rect>, alpha: u8) -> PlatformResult<()>;
    /// Sets the pixel size of a surface. The renderer decides the size (it knows the ring and the
    /// panel layout); the platform only owns the buffer and the window. A wheel is resized before
    /// its `show`; the panel may be resized any time and keeps its place below (or above) the
    /// wheel.
    fn resize(&self, surface: Surface, width: u32, height: u32) -> PlatformResult<()>;
    /// Shows the panel alone, centred horizontally on `anchor` and inside `work_area` (a card
    /// after the menu closed). The panel needs a buffer (`resize`) and a `commit` first.
    fn show_panel(&self, work_area: Rect, anchor: Point) -> PlatformResult<()>;
    /// Hides the panel window while a wheel stays (nothing to show in it); the next `commit` of
    /// the panel shows it again.
    fn hide_panel(&self);
    /// Makes the panel clickable with these card buttons (rectangles in panel pixels), or
    /// click-through again with an empty list. A click arrives as `UiEvent::CardButton`.
    fn set_card_regions(&self, card: RequestId, buttons: &[(String, Rect)]);
}

/// Where the parts of a pinned field's window are, in window pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PinnedRegions {
    /// The unpin button: a click reports `PinnedEvent::Unpin`.
    pub pin: Option<Rect>,
    /// The text area: a press reports `UiEvent::PinnedMouse`; a press elsewhere drags the window.
    pub text: Option<Rect>,
}

/// The windows of pinned search fields: small topmost windows that take the keyboard when
/// clicked. Events: `PlatformEvent::Pinned` (keys, focus, drag end, unpin) and
/// `UiEvent::PinnedMouse` (raw mouse points the render side turns into selections).
pub trait PinnedWindows: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    /// Makes the window of `id` with its top-left corner at `pos` (virtual desktop) and a pixel
    /// buffer of `width` x `height`. Creating an existing id resizes and moves it.
    fn create(&self, id: FieldId, pos: Point, width: u32, height: u32) -> PlatformResult<()>;
    fn destroy(&self, id: FieldId);
    /// Moves the window (no event; an equal position is ignored).
    fn move_to(&self, id: FieldId, pos: Point);
    /// Changes the pixel size of the window (and its buffer).
    fn resize(&self, id: FieldId, width: u32, height: u32) -> PlatformResult<()>;
    /// Runs `draw` with the pixel buffer of the window of `id`.
    fn with_buffer(
        &self,
        id: FieldId,
        draw: &mut dyn FnMut(PixelBuffer<'_>),
    ) -> PlatformResult<()>;
    /// Hands the buffer to the OS; `dirty` is the changed area (None = all).
    fn commit(&self, id: FieldId, dirty: Option<Rect>) -> PlatformResult<()>;
    /// Gives the keyboard to the window; the window that had it is remembered for `return_focus`.
    fn focus(&self, id: FieldId);
    /// Gives the keyboard back to the window that had it before a pinned window took it.
    fn return_focus(&self);
    fn set_regions(&self, id: FieldId, regions: PinnedRegions);
    /// Hides every pinned window (a game runs fullscreen) or shows them again.
    fn hide_all(&self);
    fn show_all(&self);
    /// Where the window is now (a drag moves it without the core knowing).
    fn rect_of(&self, id: FieldId) -> Option<Rect>;
}

/// Shows and hides the mouse cursor system-wide while a menu is open. The hide must end by itself
/// when the process dies (the Windows adapter relies on the OS for that). Both calls are
/// idempotent and cheap; `show` is also called at start to undo anything a dead run left.
///
/// While the cursor is hidden the owner calls `refresh` about once a second. An adapter may give
/// the cursor back by itself when the refreshes stop (a hung process stays alive, so the OS
/// would not do it). `refresh` must return at once and never wait for the adapter.
pub trait CursorVisibility: Send + Sync {
    fn hide(&self);
    /// Gives the cursor back; may return before it is done (an action is about to launch).
    fn show(&self);
    /// Gives the cursor back and waits until it is done: start and stop of the app.
    fn show_now(&self) {
        self.show();
    }
    /// "I am still alive": the cursor may stay hidden for a few seconds more.
    fn refresh(&self) {}
}

/// Finds programs the way the launcher resolves them (a path, the search path with its
/// extensions, registered application paths). Blocking filesystem and registry reads: used when
/// a configuration is loaded, never on the way to the first frame.
pub trait ExecutableFinder: Send + Sync {
    /// Whether `exe` (as written in a `run` action) names something that can be started.
    fn exists(&self, exe: &str) -> bool;
}

/// Reads and writes the clipboard text. Blocking; worker thread. Writes are tagged so clipboard
/// history and cloud sync skip them.
pub trait Clipboard: Send + Sync {
    /// The current text, `None` when the clipboard holds none.
    fn get(&self) -> PlatformResult<Option<String>>;
    fn set(&self, text: &str) -> PlatformResult<()>;
}

/// A low-level mouse hook that swallows the left click while armed and reports it as
/// `PlatformEvent::MouseClick`.
pub trait MouseHook: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    /// `side`: the back and forward buttons as well (`PlatformEvent::SideButton`).
    fn arm(&self, side: bool) -> PlatformResult<()>;
    fn observe_outside(&self) -> PlatformResult<()>;
    /// `MouseHookCmd::Hub`. A backend that cannot report `HubMouse` keeps what it did without a
    /// player: it arms when `armed`, else disarms.
    fn arm_hub(&self, armed: bool, side: bool) -> PlatformResult<()> {
        if armed {
            self.arm(side)
        } else {
            self.disarm();
            Ok(())
        }
    }
    fn disarm(&self);
}

/// Monitor queries; changes arrive as `EnvEvent::DisplayChanged`.
pub trait Displays: Send + Sync {
    fn monitors(&self) -> Vec<MonitorInfo>;
    fn at_point(&self, p: Point) -> Option<MonitorInfo>;
}

/// Foreground application query (cached by the core at open).
pub trait Foreground: Send + Sync {
    fn current(&self) -> Option<ForegroundInfo>;
}

/// Reads the selected text of the foreground app. Blocking; called on a worker, never the owner.
pub trait SelectionReader: Send + Sync {
    fn read(&self) -> PlatformResult<String>;
}

/// Synthesises keys and text. Blocking; worker thread. Our own events are tagged so the hook
/// skips them.
pub trait Injector: Send + Sync {
    /// All keys of the menu chord are physically up.
    fn chord_released(&self) -> bool;
    fn inject(&self, what: &Inject) -> PlatformResult<()>;
}

/// Starts programs and opens targets. Blocking up to the spawn; worker thread.
pub trait Launcher: Send + Sync {
    fn run(&self, action: &RunAction) -> PlatformResult<()>;
    fn open(&self, target: &str) -> PlatformResult<()>;
}

/// Tray icon and menu; emits `PlatformEvent::Tray`.
pub trait Tray: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    fn set_status(&self, status: &TrayStatus);
    /// A short notification next to the tray (used when no overlay can show a toast).
    fn balloon(&self, kind: ToastKind, text: &str);
}

/// Session lock, desktop switch, foreground and display changes; emits `PlatformEvent::Env`.
pub trait EnvWatch: Send + Sync {
    fn attach(&self, sink: Arc<dyn Sink>);
    fn start(&self) -> PlatformResult<()>;
    fn stop(&self);
    /// Whether the app needs to hear that the front window itself entered or left full screen.
    /// A system that already tells of it ignores this.
    fn watch_front_fullscreen(&self, _on: bool) {}
}
