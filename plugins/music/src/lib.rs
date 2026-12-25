//! The bundled music player of the centre of the wheel. `engine` decides what is shown and what
//! the mouse does; `mpris` (Linux) and `smtc` (Windows) read the players and carry out the
//! commands; `cover` prepares the pictures. `runtime` ties them together.

pub mod appid;
pub mod cover;
pub mod engine;
pub mod player;
pub mod runtime;
pub mod settings;

#[cfg(target_os = "linux")]
pub mod mpris;
#[cfg(windows)]
pub mod smtc;
