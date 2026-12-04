//! The fake plugin of the host tests is the real demo plugin executable (`plugins/demo`): this
//! module builds it once, finds it, and wraps a `Host` with an event queue and waiting helpers.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use haven_host::{Deadlines, Host, SpawnSpec, load_manifest};
use haven_protocol::{Capability, HostEvent, PluginId};

/// How long the helpers wait for an event before they give up.
pub const WAIT: Duration = Duration::from_secs(15);

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Directory of the real demo plugin (`plugins/demo`, holds `plugin.toml`).
pub fn demo_dir() -> PathBuf {
    workspace_root().join("plugins/demo")
}

/// Directory of the declarative example manifest.
pub fn declarative_dir() -> PathBuf {
    demo_dir().join("declarative")
}

/// Path of the demo plugin executable, built on first use (a no-op when up to date).
pub fn demo_exe() -> &'static Path {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let me = std::env::current_exe().expect("current exe");
        let profile_dir = me
            .ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == "debug" || n == "release"))
            .expect("test executable is not inside target/<profile>")
            .to_path_buf();
        let release = profile_dir.file_name().is_some_and(|n| n == "release");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut cmd = Command::new(cargo);
        cmd.args(["build", "-j", "3", "-p", "haven-plugin-demo"]);
        if release {
            cmd.arg("--release");
        }
        cmd.current_dir(workspace_root()).env("CARGO_TARGET_DIR", profile_dir.parent().expect("target dir"));
        let status = cmd.status().expect("run cargo");
        assert!(status.success(), "building the demo plugin failed");
        let exe = profile_dir.join(format!("demo-plugin{}", std::env::consts::EXE_SUFFIX));
        assert!(exe.exists(), "demo plugin not found at {}", exe.display());
        exe
    })
}

/// A host with the demo plugin and an event queue.
pub struct Rig {
    pub host: Host,
    pub rx: Receiver<(PluginId, HostEvent)>,
    pub id: PluginId,
    spec: SpawnSpec,
    log_dir: tempfile::TempDir,
}

impl Rig {
    /// Default deadlines, all host API groups of the manifest granted.
    pub fn new() -> Rig {
        Rig::with(Deadlines::default(), |_| {})
    }

    /// Custom deadlines and a hook to change the spawn spec (env, grants, ...).
    pub fn with(deadlines: Deadlines, tweak: impl FnOnce(&mut SpawnSpec)) -> Rig {
        let (host, rx) = Host::channel().expect("host");
        Rig::from_host(host, rx, deadlines, tweak)
    }

    pub fn from_host(
        host: Host,
        rx: Receiver<(PluginId, HostEvent)>,
        deadlines: Deadlines,
        tweak: impl FnOnce(&mut SpawnSpec),
    ) -> Rig {
        let manifest = load_manifest(&demo_dir().join("plugin.toml")).expect("demo manifest");
        let mut spec = SpawnSpec::from_manifest(&manifest, &demo_dir()).expect("spec");
        spec.exe = demo_exe().to_path_buf();
        spec.deadlines = deadlines;
        let log_dir = tempfile::tempdir().expect("tempdir");
        spec.stderr_log = Some(log_dir.path().join("demo.log"));
        tweak(&mut spec);
        Rig { host, rx, id: spec.id.clone(), spec, log_dir }
    }

    /// Path of the stderr log file of the plugin.
    pub fn log_path(&self) -> PathBuf {
        self.log_dir.path().join("demo.log")
    }

    /// Starts the plugin and returns the host's answer without waiting for events.
    pub fn try_spawn(&self) -> Result<u64, haven_host::Error> {
        self.host.spawn(self.spec.clone())
    }

    /// Starts the plugin (`first_start` as given) without waiting.
    pub fn spawn(&mut self, first_start: bool) {
        self.spec.first_start = first_start;
        self.host.spawn(self.spec.clone()).expect("spawn");
    }

    /// Starts the plugin and waits for `Ready`.
    pub fn start(&mut self) {
        self.spawn(true);
        self.wait(|e| matches!(e, HostEvent::Ready { .. }));
    }

    pub fn grant_only(&mut self, caps: &[Capability]) {
        self.spec.granted = caps.to_vec();
    }

    /// Next event or `None` after `timeout`.
    pub fn next_timeout(&self, timeout: Duration) -> Option<HostEvent> {
        match self.rx.recv_timeout(timeout) {
            Ok((id, ev)) => {
                assert_eq!(id, self.id);
                Some(ev)
            }
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => panic!("event channel closed"),
        }
    }

    /// Waits for the first event matching `pred`; other events are skipped. Panics on timeout.
    pub fn wait(&self, mut pred: impl FnMut(&HostEvent) -> bool) -> HostEvent {
        let start = Instant::now();
        let mut seen = Vec::new();
        while let Some(left) = WAIT.checked_sub(start.elapsed()) {
            if let Some(ev) = self.next_timeout(left) {
                if pred(&ev) {
                    return ev;
                }
                seen.push(ev);
            }
        }
        panic!("timed out; skipped events: {seen:#?}");
    }

    /// Collects every event that arrives within `quiet` of the previous one.
    pub fn drain(&self, quiet: Duration) -> Vec<HostEvent> {
        let mut out = Vec::new();
        while let Some(ev) = self.next_timeout(quiet) {
            out.push(ev);
        }
        out
    }
}

impl Default for Rig {
    fn default() -> Self {
        Self::new()
    }
}
