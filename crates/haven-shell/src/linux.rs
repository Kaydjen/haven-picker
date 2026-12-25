//! `systemd-run --user` for each program, `setsid` where there is no systemd user manager.
//!
//! `systemd-run` rather than calling `StartTransientUnit` over D-Bus: it is part of systemd
//! itself, needs no D-Bus library here and gives the exit code of a program that is waited for.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long [`open`] waits for `xdg-open` to report that it could not open the target.
const OPEN_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

/// Variables of the caller's session that a program gets on top of those systemd knows.
const SESSION: [&str; 7] = [
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "PATH",
    "LANG",
    "LANGUAGE",
];

/// A program started by [`spawn_watched`], to wait for. Dropping it leaves the program running.
#[derive(Debug)]
pub struct Spawned {
    /// `systemd-run --wait` or `setsid --wait`: ending it does not end the program.
    waiter: Option<Child>,
}

impl Spawned {
    /// The exit code once the program and everything it started in its unit has ended; `None` if
    /// it still runs after `limit`.
    pub fn wait(&mut self, limit: Duration) -> Option<i32> {
        let waiter = self.waiter.as_mut()?;
        let deadline = Instant::now() + limit;
        loop {
            match waiter.try_wait() {
                Ok(Some(status)) => return Some(code_of(status)),
                Ok(None) if Instant::now() < deadline => thread::sleep(POLL),
                _ => return None,
            }
        }
    }

    /// The exit code, however long it takes.
    pub fn wait_forever(mut self) -> io::Result<i32> {
        let mut waiter = self
            .waiter
            .take()
            .ok_or_else(|| io::Error::other("nothing to wait for"))?;
        waiter.wait().map(code_of)
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        // Somebody has to collect the waiter, or it stays as a zombie.
        if let Some(mut waiter) = self.waiter.take()
            && !matches!(waiter.try_wait(), Ok(Some(_)))
        {
            let _ = thread::Builder::new().spawn(move || waiter.wait());
        }
    }
}

fn code_of(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default())
}

/// What to run, checked: the program exists and the folder to run it in too.
struct Job<'a> {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    env: &'a BTreeMap<String, String>,
}

impl<'a> Job<'a> {
    fn new(
        program: &str,
        args: &[String],
        cwd: Option<&str>,
        env: &'a BTreeMap<String, String>,
    ) -> io::Result<Self> {
        let cwd = cwd
            .filter(|d| !d.is_empty())
            .map(std::path::absolute)
            .transpose()?;
        if let Some(d) = &cwd
            && !d.is_dir()
        {
            let text = format!("the folder `{}` does not exist", d.display());
            return Err(io::Error::new(io::ErrorKind::NotFound, text));
        }
        let path = env
            .get("PATH")
            .map(OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        let program = resolve(program, cwd.as_deref(), path.as_deref())?;
        Ok(Self {
            program,
            args: args.iter().map(OsString::from).collect(),
            cwd,
            env,
        })
    }
}

fn is_executable(p: &Path) -> bool {
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The file a program name stands for: looked up in `PATH`, or, with a `/` in it, taken as a
/// path (relative to `cwd`).
fn resolve(program: &str, cwd: Option<&Path>, path: Option<&OsStr>) -> io::Result<PathBuf> {
    let missing = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("program `{program}` not found"),
        )
    };
    if program.contains('/') {
        let p = cwd.map_or_else(|| PathBuf::from(program), |d| d.join(program));
        let p = std::path::absolute(p)?;
        if is_executable(&p) {
            return Ok(p);
        }
        if p.is_file() {
            let text = format!("`{program}` is not an executable file");
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, text));
        }
        return Err(missing());
    }
    if program.is_empty() {
        return Err(missing());
    }
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(program))
        .find(|p| is_executable(p))
        .ok_or_else(missing)
}

/// The full path of a program as [`spawn`] would find it.
pub fn find_program(name: &str) -> Option<PathBuf> {
    resolve(name, None, std::env::var_os("PATH").as_deref()).ok()
}

/// A name no other unit has: `app-haven-<program>-<pid>-<time>-<count>.service`.
fn unit_name(program: &Path) -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let name: String = program
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(64)
        .collect();
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    format!(
        "app-haven-{name}-{}-{time:x}-{n}.service",
        std::process::id()
    )
}

fn systemd_run(job: &Job, wait: bool) -> Command {
    let mut env: BTreeMap<OsString, OsString> = std::env::vars_os()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            SESSION.contains(&k.as_ref())
                || k.starts_with("LC_")
                || (k.starts_with("XDG_") && k != "XDG_ACTIVATION_TOKEN")
        })
        .collect();
    env.extend(job.env.iter().map(|(k, v)| (k.into(), v.into())));

    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--quiet", "--collect", "--slice=app.slice"])
        // A program that cannot be executed is an error here, not later in the journal.
        .arg("--service-type=exec")
        // Without this the unit ends, and takes the rest with it, when the first process of a
        // launcher script exits.
        .arg("--property=ExitType=cgroup")
        // `$NAME` in an argument stays as it is.
        .arg("--expand-environment=no")
        .arg(format!("--unit={}", unit_name(&job.program)));
    if wait {
        cmd.arg("--wait");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(dir) = job.cwd.as_ref().or(home.as_ref()) {
        let mut arg = OsString::from("--working-directory=");
        arg.push(dir);
        cmd.arg(arg);
    }
    for (k, v) in env {
        let mut arg = OsString::from("--setenv=");
        arg.push(k);
        arg.push(OsStr::from_bytes(b"="));
        arg.push(v);
        cmd.arg(arg);
    }
    cmd.arg("--")
        .arg(&job.program)
        .args(&job.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

/// `setsid --fork`: a new session, and the program's parent has ended, so neither haven's tree nor
/// its process group holds it.
fn setsid(job: &Job, wait: bool) -> Command {
    let mut cmd = Command::new("setsid");
    cmd.arg("--fork");
    if wait {
        cmd.arg("--wait");
    }
    cmd.arg(&job.program)
        .args(&job.args)
        .envs(job.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = &job.cwd {
        cmd.current_dir(dir);
    }
    cmd
}

fn has_systemd() -> bool {
    Command::new("systemctl")
        .args(["--user", "show", "--property=Version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Starts a program that does not depend on the caller. `program` is a name in `PATH` or a path;
/// the arguments reach it as they are, without a shell. It runs in `cwd` (else the home folder, or
/// without systemd the caller's folder) with the session's environment plus `env`.
pub fn spawn(
    program: &str,
    args: &[String],
    cwd: Option<&str>,
    env: &BTreeMap<String, String>,
) -> io::Result<()> {
    let job = Job::new(program, args, cwd, env)?;
    let run = systemd_run(&job, false).stderr(Stdio::piped()).output();
    let refused = match run {
        Ok(out) if out.status.success() => return Ok(()),
        Ok(out) if has_systemd() => {
            let text = String::from_utf8_lossy(&out.stderr);
            return Err(io::Error::other(format!(
                "`{program}` did not start: {}",
                text.trim()
            )));
        }
        Ok(_) => None,
        Err(e) => Some(e),
    };
    let status = setsid(&job, false)
        .status()
        .map_err(|e| refused.unwrap_or(e))?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("`{program}` did not start")))
    }
}

/// Like [`spawn`], but only ever in a unit of the systemd user manager, never `setsid`: for a
/// caller whose own process tree and process group must not hold the program. The loader
/// variables (`LD_*`) that the caller was started with reach neither `systemd-run` nor the
/// program. The arguments need not be UTF-8.
pub fn spawn_unit(program: &Path, args: &[OsString]) -> io::Result<()> {
    let env = BTreeMap::new();
    let program = program
        .to_str()
        .ok_or_else(|| io::Error::other("the path of the program is not UTF-8"))?;
    let mut job = Job::new(program, &[], None, &env)?;
    job.args = args.to_vec();
    let mut cmd = systemd_run(&job, false);
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"LD_") {
            cmd.env_remove(name);
        }
    }
    let out = cmd.stderr(Stdio::piped()).output()?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::other(why.trim().to_owned()))
}

/// Like [`spawn`], for a caller that wants to know how the program ended. A program that cannot
/// be executed shows as a failing exit code.
pub fn spawn_watched(
    program: &str,
    args: &[String],
    cwd: Option<&str>,
    env: &BTreeMap<String, String>,
) -> io::Result<Spawned> {
    let job = Job::new(program, args, cwd, env)?;
    let mut cmd = if has_systemd() {
        systemd_run(&job, true)
    } else {
        setsid(&job, true)
    };
    let waiter = cmd.stderr(Stdio::null()).spawn()?;
    Ok(Spawned {
        waiter: Some(waiter),
    })
}

/// `scheme:rest`; one letter before the colon is not a scheme.
fn is_url(target: &str) -> bool {
    target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

/// Opens a file, a folder or a link with the program the desktop has for it (`xdg-open`), in a
/// unit of its own.
pub fn open(target: &str) -> io::Result<()> {
    let expanded = match (target.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(target),
    };
    let target = if !target.is_empty() && expanded.exists() {
        // Absolute, so that it is found from any folder and is never read as an option.
        std::path::absolute(&expanded)?
            .to_string_lossy()
            .into_owned()
    } else if is_url(target) {
        target.to_owned()
    } else {
        let text = format!("`{target}` does not exist");
        return Err(io::Error::new(io::ErrorKind::NotFound, text));
    };
    let mut opener = spawn_watched("xdg-open", &[target], None, &BTreeMap::new())?;
    let code = opener.wait(OPEN_WAIT);
    // Still running: the program it opened is its child. Stop waiting, not the program.
    if code.is_none()
        && let Some(mut waiter) = opener.waiter.take()
    {
        let _ = waiter.kill();
        let _ = waiter.wait();
    }
    match code {
        None | Some(0) => Ok(()),
        Some(3) => Err(io::Error::other("no program is set up to open it")),
        Some(code) => Err(io::Error::other(format!(
            "xdg-open failed with code {code}"
        ))),
    }
}
