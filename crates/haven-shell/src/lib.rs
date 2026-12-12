//! Starting the user's programs so that they never depend on haven.
//!
//! Every program is created as a child of the Windows shell (Explorer), as if the user had opened
//! it there: it is not part of haven's process tree or job, so ending haven, one of its plugins,
//! its scheduled task or "the whole process tree" leaves it running. It also gets the shell's
//! rights: the same as a program opened from the desktop or the Start menu, not haven's.
//!
//! **All code in haven that starts a program for the user goes through this crate.**

#![cfg(windows)]
#![allow(unsafe_code)]
// Windows error codes are passed around as both `u32` and `i32`.
#![allow(clippy::cast_possible_wrap)]

mod win;

pub use win::{Spawned, helper_main, open, pass_foreground, spawn};
