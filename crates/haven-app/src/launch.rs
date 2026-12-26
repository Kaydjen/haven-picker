//! `haven launch`, what a click in the menu of applications runs: a haven that does not run is
//! started on its own and waited for; the caller then opens the settings window.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::guard_linux::own_exe;

/// How long a haven that was just started gets to answer.
pub const LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

/// Returns once haven answers, starting it first if it does not.
pub fn ensure_running(
    mut answers: impl FnMut() -> bool,
    start: impl FnOnce() -> Result<(), String>,
    limit: Duration,
) -> Result<(), String> {
    if answers() {
        return Ok(());
    }
    start()?;
    let began = Instant::now();
    while !answers() {
        if began.elapsed() >= limit {
            return Err(format!(
                "haven was started but does not answer after {} s; its log says why",
                limit.as_secs()
            ));
        }
        thread::sleep(POLL);
    }
    Ok(())
}

/// Starts haven so that it does not end with the caller: in a unit of its own, or without
/// systemd in a session of its own.
pub fn start(args: &[OsString]) -> Result<(), String> {
    let exe = own_exe().map_err(|e| e.to_string())?;
    if exe == Path::new("/proc/self/exe") {
        return Err("the haven program was removed".into());
    }
    let unreadable = "a path or name is not readable text";
    let exe = exe.to_str().ok_or(unreadable)?;
    let args = args
        .iter()
        .map(|a| a.to_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or(unreadable)?;
    haven_shell::spawn(exe, &args, None, &BTreeMap::new())
        .map_err(|e| format!("haven did not start: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_haven_is_not_started_again() {
        let done = ensure_running(|| true, || Err("started".into()), LIMIT);
        assert_eq!(done, Ok(()));
    }

    #[test]
    fn a_stopped_haven_is_started_and_waited_for() {
        let (mut asked, mut started) = (0, false);
        let done = ensure_running(
            || {
                asked += 1;
                asked > 3
            },
            || {
                started = true;
                Ok(())
            },
            LIMIT,
        );
        assert_eq!(done, Ok(()));
        assert!(started);
        assert_eq!(asked, 4);
    }

    #[test]
    fn a_haven_that_cannot_start_or_stays_silent_is_an_error() {
        let failed = ensure_running(|| false, || Err("no".into()), LIMIT);
        assert_eq!(failed, Err("no".into()));
        let silent = ensure_running(|| false, || Ok(()), Duration::from_millis(100));
        assert!(silent.unwrap_err().contains("does not answer"));
    }
}
