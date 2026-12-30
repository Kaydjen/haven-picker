//! Windows implementation of the platform traits.
//!
//! Every adapter that owns windows or hooks runs on its own thread (see `host`) and posts
//! `PlatformEvent`s to the `Sink` it got from `attach`; nothing here calls back into the core.
#![allow(unsafe_code)]
// FFI-heavy crate: the Win32 integer types and raw pointers are what the calls take.
#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_lossless,
    clippy::borrow_as_ptr,
    clippy::ptr_as_ptr
)]

pub mod cmdline;
pub mod edge;
pub mod fullscreen;
pub mod hookcore;
// Used only by the Windows hooks; elsewhere just its tests run.
#[cfg_attr(not(windows), allow(dead_code))]
mod hotkeyhook;
pub mod keymap;
// Used only by the Windows hook; elsewhere just its tests run.
#[cfg_attr(not(windows), allow(dead_code))]
mod mousecore;

#[cfg(windows)]
mod clock;
#[cfg(windows)]
mod cursor;
#[cfg(windows)]
mod displays;
#[cfg(windows)]
mod env;
#[cfg(windows)]
mod filepicker;
#[cfg(windows)]
mod finder;
#[cfg(windows)]
mod foreground;
#[cfg(windows)]
mod guard;
#[cfg(windows)]
mod job;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod hotkeys;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod keyboard;
#[cfg(windows)]
mod launcher;
#[cfg(windows)]
mod mousehook;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod pinned;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod pointer;
#[cfg(windows)]
mod selection;
#[cfg(windows)]
mod shared;
#[cfg(windows)]
mod shield;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod util;
#[cfg(windows)]
mod vsync;

#[cfg(windows)]
pub use clock::{QpcClock, qpc_to_ms};
#[cfg(windows)]
pub use util::{attach_parent_console, system_animations};
#[cfg(windows)]
pub use cursor::{WinCursor, restore_system_cursors};
#[cfg(windows)]
pub use displays::WinDisplays;
#[cfg(windows)]
pub use env::WinEnvWatch;
#[cfg(windows)]
pub use filepicker::choose_program;
#[cfg(windows)]
pub use finder::WinExeFinder;
#[cfg(windows)]
pub use foreground::WinForeground;
#[cfg(windows)]
pub use guard::{HUNG_EXIT_CODE, ProcessHandle, Vitals, end_last_at_shutdown, message_box, session_ending};
#[cfg(windows)]
pub use job::{TreeJob, process_alive};
#[cfg(windows)]
pub use hotkeys::WinHotkeys;
#[cfg(windows)]
pub use input::{WinInjector, send_hotkey, send_key, send_text};
#[cfg(windows)]
pub use instance::{MutexError, NamedMutex};
#[cfg(windows)]
pub use keyboard::{WinKeyCapture, translate_key};
#[cfg(windows)]
pub use launcher::WinLauncher;
#[cfg(windows)]
pub use mousehook::WinMouseHook;
#[cfg(windows)]
pub use overlay::{HitRegion, WinOverlay, is_topmost_fighter, panel_size, wheel_side};
#[cfg(windows)]
pub use pinned::WinPinned;
#[cfg(windows)]
pub use pipe::{current_user_sid, pipe_sddl, pipe_security_descriptor, sddl_for_sid};
#[cfg(windows)]
pub use platform::{WinPlatform, init_process};
#[cfg(windows)]
pub use pointer::{EdgeRule, WinPointer};
#[cfg(windows)]
pub use selection::{WinClipboard, WinSelection, restore_allowed, snapshot, write_tagged};
#[cfg(windows)]
pub use shared::Shared;
#[cfg(windows)]
pub use tray::{WinTray, render_icon_bgra};
#[cfg(windows)]
pub use vsync::vsync_wait;
