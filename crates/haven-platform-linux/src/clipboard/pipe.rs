//! The pipes through which clipboard content moves, never waited on without an end.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::thread;
use std::time::Instant;

use haven_api::{PlatformError, PlatformResult};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// Everything the other side writes until it closes its end.
pub(super) fn read_until(from: OwnedFd, end: Instant, limit: usize) -> PlatformResult<Vec<u8>> {
    let mut from = File::from(from);
    let mut out = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(PlatformError::new(
                "timeout",
                "the program that owns the clipboard does not answer",
            ));
        }
        let wait = Timespec::try_from(left).unwrap_or(Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        });
        let mut fds = [PollFd::new(&from, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(PlatformError::new("os_error", format!("clipboard: {e}"))),
        }
        match from.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) if out.len() + n > limit => {
                return Err(PlatformError::new(
                    "too_large",
                    "the clipboard is too large",
                ));
            }
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(PlatformError::new("os_error", format!("clipboard: {e}"))),
        }
    }
}

/// Writes on a thread of its own: a reader that never reads must not stop anything else.
pub(super) fn write_aside(to: OwnedFd, bytes: std::sync::Arc<Vec<u8>>) {
    let spawned = thread::Builder::new()
        .name("haven-paste".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            // The reader may close early.
            let _ = File::from(to).write_all(&bytes);
        });
    if spawned.is_err() {
        tracing::warn!("cannot start a thread to hand over the clipboard");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::pipe::{PipeFlags, pipe_with};
    use std::time::Duration;

    #[test]
    fn a_silent_writer_ends_in_a_timeout() {
        let (from, keep) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let start = Instant::now();
        let got = read_until(from, start + Duration::from_millis(50), 100);
        assert_eq!(got.unwrap_err().kind, "timeout");
        assert!(start.elapsed() < Duration::from_secs(1));
        drop(keep);
    }

    #[test]
    fn what_is_written_arrives_and_the_limit_holds() {
        for (limit, ok) in [(5, true), (4, false)] {
            let (from, to) = pipe_with(PipeFlags::CLOEXEC).unwrap();
            write_aside(to, std::sync::Arc::new(b"hello".to_vec()));
            let got = read_until(from, Instant::now() + Duration::from_secs(5), limit);
            assert_eq!(got.ok(), ok.then(|| b"hello".to_vec()));
        }
    }
}
