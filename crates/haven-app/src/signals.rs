//! SIGTERM, SIGINT and SIGHUP are a normal end (logout, `kill`, Ctrl+C, a closed terminal):
//! haven quits the usual way, and its guard does not bring it back.

use std::io;
use std::sync::Arc;
use std::thread;

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

use crate::app::Supervision;
use crate::inbox::{Inbound, Inbox};

/// Turns the signals into a quit. A second one ends the process at once.
pub fn watch(inbox: Inbox, supervision: Option<Arc<dyn Supervision>>) -> io::Result<()> {
    // Whoever started haven with a signal ignored (`nohup`) keeps it that way.
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let ignored = ignored(&status);
    let wanted = [SIGTERM, SIGINT, SIGHUP]
        .into_iter()
        .filter(|s| ignored & (1 << (s - 1)) == 0);
    let mut signals = Signals::new(wanted)?;
    thread::Builder::new()
        .name("haven-signals".into())
        .spawn(move || {
            let mut asked = false;
            for signal in signals.forever() {
                if asked {
                    let _ = emulate_default_handler(signal);
                }
                asked = true;
                tracing::info!("signal {signal}: haven quits");
                // Already now: should quitting fail, it is still not to be started again.
                if let Some(s) = &supervision {
                    s.quitting();
                }
                inbox.post(Inbound::Stop);
            }
        })?;
    Ok(())
}

/// The `SigIgn` mask of `/proc/<pid>/status`.
fn ignored(status: &str) -> u64 {
    status
        .lines()
        .find_map(|l| l.strip_prefix("SigIgn:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ignored_signals_are_read_from_the_status() {
        let mask = ignored("Name:\thaven\nSigIgn:\t0000000000001001\n");
        assert_eq!(mask, 0x1001);
        assert_ne!(mask & (1 << (SIGHUP - 1)), 0);
        assert_eq!(mask & (1 << (SIGTERM - 1)), 0);
        assert_eq!(ignored(""), 0);
    }
}
