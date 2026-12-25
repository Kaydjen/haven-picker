//! Shared by the app-level tests: a backend made of the fake platform, and an instance of the
//! whole app running on it (real core, real plugin host, real renderers, no desktop).

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::format_push_string,
    clippy::unused_self
)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use haven_app::app::{RunOptions, RunOutcome, run_with};
use haven_app::backend::Backend;
use haven_app::error::AppError;
use haven_app::instance::InstanceId;
use haven_app::ipc::{Request, Response, send};
use haven_app::settings::WindowCommand;
use haven_testkit::FakePlatform;
use serde_json::Value;
use tempfile::TempDir;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub fn unique_id() -> InstanceId {
    InstanceId::new(Some(&format!(
        "wire{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )))
}

pub fn backend(f: &FakePlatform) -> Backend {
    Backend {
        info: Arc::new(f.clone()),
        hotkeys: Arc::new(f.clone()),
        keys: Arc::new(f.clone()),
        mouse: Arc::new(f.clone()),
        pointer: Arc::new(f.clone()),
        overlay: Arc::new(f.clone()),
        pinned: Arc::new(f.clone()),
        displays: Arc::new(f.clone()),
        foreground: Arc::new(f.clone()),
        selection: Arc::new(f.clone()),
        injector: Arc::new(f.clone()),
        launcher: Arc::new(f.clone()),
        tray: Arc::new(f.clone()),
        env: Arc::new(f.clone()),
        clipboard: Arc::new(f.clone()),
        cursor: Arc::new(f.clone()),
        finder: Arc::new(f.clone()),
        vsync: Arc::new(|| thread::sleep(Duration::from_millis(8))),
        set_raw_factor: Arc::new(|_| {}),
        set_hook_suspended: Arc::new(|_| {}),
        refresh_hotkey_hook: Arc::new(|| {}),
        system_animations: || true,
        fonts_dir: haven_ui::system_fonts_dir(),
        rebuild: None,
    }
}

/// A menu `name` of four slots; `slots` are the `action = ...` tables of the slots in order.
pub fn menu_toml(name: &str, hotkey: &str, actions: &[&str]) -> String {
    let mut s = format!("[menus.{name}]\nhotkey = \"{hotkey}\"\n");
    for (i, a) in actions.iter().enumerate() {
        s.push_str(&format!(
            "[[menus.{name}.slots]]\nid = \"s{i}\"\naction = {a}\n"
        ));
    }
    s
}

pub fn run_slot(exe: &str) -> String {
    format!("{{ type = \"run\", exe = \"{exe}\" }}")
}

pub fn demo_slot(action: &str, text: &str) -> String {
    format!(
        "{{ type = \"plugin\", plugin = \"demo\", action = \"{action}\", params = {{ text = \"{text}\" }} }}"
    )
}

/// One app instance on the fake platform.
pub struct Harness {
    pub fake: FakePlatform,
    pub id: InstanceId,
    pub dir: TempDir,
    thread: Option<JoinHandle<Result<RunOutcome, AppError>>>,
}

impl Harness {
    /// Starts the app with this `config.toml`; the demo plugin is installed in `plugins/demo`.
    pub fn start(config: &str) -> Self {
        Self::start_with(config, |_| {})
    }

    /// Like `start`, after `setup` prepared the fake platform (before the first config load).
    pub fn start_with(config: &str, setup: impl FnOnce(&FakePlatform)) -> Self {
        Self::start_saved(config, None, setup)
    }

    /// Like `start`, allowing the caller to customize the `Backend` before `Owner` starts.
    pub fn start_with_backend(
        config: &str,
        customize: impl FnOnce(&FakePlatform, &mut Backend),
    ) -> Self {
        Self::start_inner(config, None, |_| {}, customize, None)
    }

    /// Like `start_with`, with a `state/fields.toml` left by an earlier run.
    pub fn start_saved(config: &str, fields: Option<&str>, setup: impl FnOnce(&FakePlatform)) -> Self {
        Self::start_inner(config, fields, setup, |_, _| {}, None)
    }

    /// An instance that opens its settings window with this command.
    pub fn start_with_window(config: &str, window: WindowCommand) -> Self {
        Self::start_inner(config, None, |_| {}, |_, _| {}, Some(window))
    }

    fn start_inner(
        config: &str,
        fields: Option<&str>,
        setup: impl FnOnce(&FakePlatform),
        customize: impl FnOnce(&FakePlatform, &mut Backend),
        window: Option<WindowCommand>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.toml"), config).unwrap();
        if let Some(f) = fields {
            fs::create_dir_all(dir.path().join("state")).unwrap();
            fs::write(dir.path().join("state").join("fields.toml"), f).unwrap();
        }
        let plugin = dir.path().join("plugins").join("demo");
        fs::create_dir_all(&plugin).unwrap();
        fs::copy(
            haven_testkit::fake_plugin::demo_dir().join("plugin.toml"),
            plugin.join("plugin.toml"),
        )
        .unwrap();
        let exe = haven_testkit::fake_plugin::demo_exe();
        fs::copy(
            exe,
            plugin.join(format!("demo-plugin{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        let fake = FakePlatform::windows_like();
        setup(&fake);
        let id = unique_id();
        let mut options = RunOptions::new(dir.path().to_owned(), id.clone());
        options.debounce = Duration::from_millis(100);
        // Plugins start on first use in the tests.
        options.prestart_delay = Duration::from_secs(3600);
        options.note_time = Duration::from_millis(1500);
        options.cursor_refresh = Duration::from_millis(50);
        options.window = window;
        let mut b = backend(&fake);
        customize(&fake, &mut b);
        let thread = thread::spawn(move || run_with(&options, b));
        let h = Self {
            fake,
            id,
            dir,
            thread: Some(thread),
        };
        h.wait_ready();
        h
    }

    fn wait_ready(&self) {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            if send(&self.id, &Request::State).is_ok_and(|r| r.ok) {
                // The hotkeys are registered during the first config apply.
                if self
                    .fake
                    .wait(Duration::from_secs(5), |c| {
                        c.iter().any(|c| matches!(c, haven_testkit::Call::HotkeysSet(_)))
                    })
                {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("instance did not come up");
    }

    pub fn req(&self, r: &Request) -> Response {
        send(&self.id, r).unwrap()
    }

    pub fn state(&self) -> Value {
        let r = self.req(&Request::State);
        assert!(r.ok, "{r:?}");
        r.data.unwrap()
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    /// The text of `state/fields.toml`, if it was written.
    pub fn fields_file(&self) -> Option<String> {
        fs::read_to_string(self.dir.path().join("state").join("fields.toml")).ok()
    }

    pub fn write_config(&self, text: &str) {
        fs::write(self.config_path(), text).unwrap();
    }

    pub fn until(&self, what: &str, mut cond: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while Instant::now() < end {
            if cond() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}");
    }

    pub fn quit(mut self) -> RunOutcome {
        let r = self.req(&Request::Quit);
        assert!(r.ok);
        self.thread.take().unwrap().join().unwrap().unwrap()
    }
}
