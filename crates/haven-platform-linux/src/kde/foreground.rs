//! `Foreground` from `KWin`'s window list: not there yet.

use haven_api::{Foreground, ForegroundInfo};

pub struct KdeForeground;

impl Foreground for KdeForeground {
    fn current(&self) -> Option<ForegroundInfo> {
        None
    }
}
