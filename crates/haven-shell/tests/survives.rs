//! The worst case for a started program: the process that started it sits in a job that kills
//! everything on close and lets nothing break away (as the Task Scheduler job haven runs in), and
//! then that process is ended together with its whole tree and the job is closed. Programs started
//! through `haven-shell` must live on; a program started the plain way (the control) must not, or
//! the test proves nothing.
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

#[cfg(not(windows))]
fn main() {}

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
