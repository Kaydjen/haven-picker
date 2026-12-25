//! Starting the user's programs so that they never depend on haven.
//!
//! On Windows every program is created as a child of the Windows shell (Explorer), as if the user
//! had opened it there: it is not part of haven's process tree or job, so ending haven, one of its
//! plugins, its scheduled task or "the whole process tree" leaves it running. It also gets the
//! shell's rights: the same as a program opened from the desktop or the Start menu, not haven's.
//!
//! On Linux every program is started in its own transient unit of the systemd user manager: it is
//! a child of systemd, outside haven's process tree, process group and cgroup. Without systemd it
//! is detached with `setsid` instead.
//!
//! **All code in haven that starts a program for the user goes through this crate.**

#![cfg(any(windows, target_os = "linux"))]
// Only the Windows side calls the system directly.
#![cfg_attr(windows, allow(unsafe_code))]
// Windows error codes are passed around as both `u32` and `i32`.
#![cfg_attr(windows, allow(clippy::cast_possible_wrap))]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;

#[cfg(target_os = "linux")]
pub use linux::{Spawned, find_program, open, spawn, spawn_unit, spawn_watched};
#[cfg(windows)]
pub use win::{Spawned, helper_main, open, pass_foreground, spawn};
