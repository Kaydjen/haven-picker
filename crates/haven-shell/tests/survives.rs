//! The worst case for a started program. On Windows the process that started it sits in a job that
//! kills everything on close and lets nothing break away (as the Task Scheduler job haven runs
//! in), and then that process is ended together with its whole tree and the job is closed. On
//! Linux the starter is killed with SIGKILL together with its whole process group, once with the
//! systemd user manager and once without. Programs started through `haven-shell` must live on; a
//! program started the plain way (the control) must not, or the test proves nothing.
//!
//! A test with its own `main` (no harness), so that it can also act as the helper of `open`.

#![allow(unsafe_code)]

#[cfg(windows)]
fn main() {
    if let Some(code) = haven_shell::helper_main() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--as-plugin") => win::as_plugin(&args[1]),
        // `cargo test` passes harness flags; any other first argument is one of them.
        _ => win::check(),
    }
}

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--as-haven") => linux::as_haven(std::path::Path::new(&args[1])),
        // `cargo test` passes harness flags; any other first argument is one of them.
        _ => linux::check(),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Writes its pid into the file given as its first argument and stays.
    const STAY: &str = "#!/bin/sh\necho $$ > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"\nexec sleep 60\n";

    fn script(path: &Path, text: &str) {
        fs::write(path, text).expect("script");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    fn wait_for(f: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        f()
    }

    fn read(path: &Path) -> String {
        assert!(wait_for(|| path.exists()), "{} was not written", path.display());
        fs::read_to_string(path).expect("read")
    }

    fn alive(pid: &str) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| !s.rsplit(')').next().unwrap_or_default().trim_start().starts_with('Z'))
    }

    fn kill(target: &str) {
        let _ = Command::new("kill").args(["-KILL", "--", target]).stderr(Stdio::null()).status();
    }

    /// Stands for haven: starts programs in the three ways, then keeps running.
    // The control program is never waited for: it is there to die with this process.
    #[allow(clippy::zombie_processes)]
    pub fn as_haven(dir: &Path) {
        let stay = dir.join("stay").to_string_lossy().into_owned();
        let file = |n: &str| dir.join(n).to_string_lossy().into_owned();
        let none = BTreeMap::new();
        haven_shell::spawn(&stay, &[file("spawned")], None, &none).expect("spawn");
        // `xdg-open` here is the script of the test folder, first in PATH.
        haven_shell::open(&file("watched")).expect_err("a target that does not exist");
        fs::write(file("target"), "").expect("target");
        haven_shell::open(&file("target")).expect("open");
        let _control = Command::new(&stay).arg(file("control")).spawn().expect("control");
        fs::write(file("ready"), "").expect("ready");
        std::thread::sleep(Duration::from_secs(60));
    }

    fn survives(systemd: bool) {
        let temp = tempfile::tempdir().expect("temp folder");
        let dir = temp.path();
        script(&dir.join("stay"), STAY);
        // Opening `<dir>/target` writes `<dir>/target.pid`.
        script(
            &dir.join("xdg-open"),
            "#!/bin/sh\necho $$ > \"$1.tmp\" && mv \"$1.tmp\" \"$1.pid\"\nexec sleep 60\n",
        );
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default());
        let mut cmd = Command::new(std::env::current_exe().expect("exe"));
        cmd.args(["--as-haven".as_ref(), dir.as_os_str()]).env("PATH", path).process_group(0);
        if !systemd {
            cmd.env("XDG_RUNTIME_DIR", dir).env_remove("DBUS_SESSION_BUS_ADDRESS");
        }
        let mut haven = cmd.spawn().expect("haven");
        // `open` waits a while for its opener, which stays here as a program it opened would.
        assert!(wait_for(|| dir.join("ready").exists()), "haven got no further than its programs");
        let pids = ["spawned", "target.pid", "control"].map(|n| read(&dir.join(n)).trim().to_owned());
        let cgroup = |pid: &str| fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        let own_units = [&pids[0], &pids[1]].map(|p| cgroup(p).contains("app-haven-"));
        let before = pids.each_ref().map(|p| alive(p));

        kill(&haven.id().to_string());
        kill(&format!("-{}", haven.id()));
        let _ = haven.wait();
        let control_died = wait_for(|| !alive(&pids[2]));
        std::thread::sleep(Duration::from_millis(500));
        let after = pids.each_ref().map(|p| alive(p));
        for p in &pids {
            kill(p);
        }

        println!("systemd={systemd} own units={own_units:?} alive {before:?} -> {after:?}");
        assert_eq!(before, [true; 3], "all three programs started");
        assert!(control_died, "the control program outlived the kill: the test proves nothing");
        assert!(after[0], "a program started by spawn died with its starter");
        assert!(after[1], "a program started by open died with its starter");
        assert_eq!(own_units, [systemd; 2], "a unit of its own exactly when there is systemd");
    }

    /// Arguments, folder, variables and exit code arrive as they are.
    fn passes_everything_on() {
        let temp = tempfile::tempdir().expect("temp folder");
        // `%` and `$` mean something to systemd.
        let cwd = temp.path().join("a %h $HOME dir");
        fs::create_dir(&cwd).expect("cwd");
        let out = temp.path().join("out");
        script(
            &temp.path().join("report"),
            "#!/bin/sh\nout=$1; shift\n{ pwd; printf '%s\\n' \"$HAVEN_TEST\" \"$PATH\" \"$@\"; } \
             > \"$out.tmp\"\nmv \"$out.tmp\" \"$out\"\nexit 7\n",
        );
        let program = temp.path().join("report").to_string_lossy().into_owned();
        let odd = ["a b", "\"q\" 'q'", "$HOME ${PATH}", "%h %%", ";", "*", "", "--wait", "back\\slash"];
        let args: Vec<String> = std::iter::once(out.to_string_lossy().into_owned())
            .chain(odd.iter().map(|s| (*s).to_owned()))
            .collect();
        let env = BTreeMap::from([("HAVEN_TEST".to_owned(), "x y $z %h".to_owned())]);
        let cwd_text = cwd.to_string_lossy().into_owned();
        let check = || {
            let text = read(&out);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines[0], cwd_text);
            assert_eq!(lines[1], "x y $z %h");
            assert_eq!(lines[2], std::env::var("PATH").expect("PATH"));
            assert_eq!(lines[3..], odd);
            fs::remove_file(&out).expect("remove");
        };
        haven_shell::spawn(&program, &args, Some(&cwd_text), &env).expect("spawn");
        check();
        let mut watched =
            haven_shell::spawn_watched(&program, &args, Some(&cwd_text), &env).expect("watched");
        assert_eq!(watched.wait(Duration::from_secs(10)), Some(7));
        check();
    }

    fn errors_come_back() {
        let temp = tempfile::tempdir().expect("temp folder");
        let none = BTreeMap::new();
        let plain = temp.path().join("plain");
        fs::write(&plain, "text").expect("file");
        let kind = |program: &str, cwd: Option<&str>| {
            haven_shell::spawn(program, &[], cwd, &none).expect_err(program).kind()
        };
        assert_eq!(kind("haven-no-such-program", None), ErrorKind::NotFound);
        assert_eq!(kind("/no/such/file", None), ErrorKind::NotFound);
        assert_eq!(kind("", None), ErrorKind::NotFound);
        assert_eq!(kind(&plain.to_string_lossy(), None), ErrorKind::PermissionDenied);
        assert_eq!(kind("true", Some("/no/such/folder")), ErrorKind::NotFound);
        let broken = temp.path().join("broken");
        script(&broken, "#!/no/such/interpreter\n");
        if PathBuf::from(format!(
            "{}/systemd/private",
            std::env::var("XDG_RUNTIME_DIR").unwrap_or_default()
        ))
        .exists()
        {
            // Only systemd tells that the file could not be executed.
            haven_shell::spawn(&broken.to_string_lossy(), &[], None, &none).expect_err("broken");
        }
        let open = haven_shell::open("/no/such/file").expect_err("open");
        assert_eq!(open.kind(), ErrorKind::NotFound);
    }

    pub fn check() {
        passes_everything_on();
        errors_come_back();
        let systemd = Command::new("systemctl")
            .args(["--user", "show", "--property=Version"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if systemd {
            survives(true);
        } else {
            println!("survives: no systemd user manager, only the fallback is checked");
        }
        survives(false);
        println!("survives: ok");
    }
}

#[cfg(windows)]
mod win {
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, SW_HIDE};

    /// A long-running, windowless program told apart by its `-w` value.
    fn ping(tag: &str, n: u8) -> String {
        format!("-n 120 -w {tag}{n} 127.0.0.1")
    }

    /// Stands for a plugin: waits to be put into the job, starts three programs, keeps running.
    pub fn as_plugin(tag: &str) {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).expect("go");
        let spawned = haven_shell::spawn(
            &format!("ping.exe {}", ping(tag, 1)),
            None,
            None,
            SW_HIDE as u16,
            CREATE_NO_WINDOW,
        );
        let opened = haven_shell::open("open", "ping.exe", Some(&ping(tag, 2)), None, SW_HIDE);
        let control = Command::new("ping.exe")
            .raw_arg(ping(tag, 3))
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        println!("spawn={:?} open={:?} control={:?}", spawned.is_ok(), opened, control.is_ok());
        std::thread::sleep(Duration::from_secs(120));
    }

    fn pids(tag: &str) -> [u32; 3] {
        let script = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | \
             ForEach-Object {{ if ($_.CommandLine -match '-w {tag}(\\d) ') \
             {{ \"$($Matches[1]) $($_.ProcessId)\" }} }}"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .expect("powershell");
        let mut found = [0; 3];
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some((n, pid)) = line.trim().split_once(' ') {
                let n: usize = n.parse().expect("n");
                found[n - 1] = pid.parse().expect("pid");
            }
        }
        found
    }

    fn alive(pid: u32) -> bool {
        // SAFETY: plain calls; the handle is checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0;
            let ok = GetExitCodeProcess(h, &raw mut code);
            CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE as u32
        }
    }

    pub fn check() {
        // SAFETY: plain call.
        if unsafe { GetShellWindow() }.is_null() {
            println!("survives: no desktop shell in this session, skipped");
            return;
        }
        let tag = (std::process::id() % 9000 + 1000).to_string();

        // SAFETY: plain calls; the struct is plain data for which all-zero is valid.
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            assert!(!job.is_null(), "job");
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            assert!(set != 0, "job limits");
            job
        };

        let mut plugin = Command::new(std::env::current_exe().expect("exe"))
            .args(["--as-plugin", &tag])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("plugin");
        // SAFETY: both handles are live.
        let adopted = unsafe { AssignProcessToJobObject(job, plugin.as_raw_handle()) };
        assert!(adopted != 0, "plugin into the job");
        plugin.stdin.take().expect("stdin").write_all(b"go\n").expect("go");
        let mut report = String::new();
        BufReader::new(plugin.stdout.take().expect("stdout"))
            .read_line(&mut report)
            .expect("report");
        println!("plugin: {}", report.trim());

        let [spawned, opened, control] = pids(&tag);
        let found = spawned != 0 && opened != 0 && control != 0;
        let control_ran = alive(control);

        // End the plugin with its whole tree, then close the job: both ways haven can be ended.
        let _ = Command::new("taskkill")
            .args(["/t", "/f", "/pid", &plugin.id().to_string()])
            .output();
        // SAFETY: the job handle is ours and closed once.
        unsafe { CloseHandle(job) };
        std::thread::sleep(Duration::from_secs(1));

        let result = [alive(spawned), alive(opened), alive(control)];
        for pid in [spawned, opened, control] {
            if pid != 0 {
                let _ = Command::new("taskkill").args(["/f", "/pid", &pid.to_string()]).output();
            }
        }
        let _ = plugin.wait();

        println!("pids spawn={spawned} open={opened} control={control}; alive {result:?}");
        assert!(found, "all three programs started");
        assert!(control_ran, "the control program ended by itself: the test proves nothing");
        assert!(!result[2], "the control program outlived the kill: the test proves nothing");
        assert!(result[0], "a program started by spawn died with its starter");
        assert!(result[1], "a program started by open died with its starter");
        println!("survives: ok");
    }
}
