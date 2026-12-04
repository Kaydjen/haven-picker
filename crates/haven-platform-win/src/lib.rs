//! Windows implementation of the platform traits.
#![allow(unsafe_code)]

#[cfg(windows)]
mod instance;

#[cfg(windows)]
pub use instance::{MutexError, NamedMutex};
