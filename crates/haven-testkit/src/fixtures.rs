//! Ready-made configs, monitors and the capability matrix of design section 9.

use std::sync::Arc;

use haven_api::action::RunAction;
use haven_api::{
    ActionSpec, Builtin, Capabilities, Config, DpiScale, KeyCaptureMode, Menu, MonitorId,
    MonitorInfo, Rect, Slot, Value,
};

/// A 1920x1080 monitor at the given DPI scale.
pub fn std_monitor(dpi: f32) -> MonitorInfo {
    MonitorInfo {
        id: MonitorId(1),
        rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
        dpi_scale: DpiScale(dpi),
        refresh_hz: 60,
        primary: true,
    }
}

pub fn slot(id: &str, action: ActionSpec) -> Slot {
    Slot {
        line: None,
        id: id.to_owned(),
        label: None,
        icon: None,
        quick_key: None,
        color: None,
        weight: 1.0,
        height: 1.0,
        action: Some(action),
        disabled: None,
    }
}

pub fn run(exe: &str) -> ActionSpec {
    ActionSpec::Run(RunAction {
        exe: exe.to_owned(),
        args: Vec::new(),
        cwd: None,
        env: std::collections::BTreeMap::default(),
        window: None,
        elevate: false,
        if_running: None,
        wait: false,
        detach: false,
        shell: None,
        stdout: None,
    })
}

pub fn plugin_action(plugin: &str, action: &str) -> ActionSpec {
    ActionSpec::Plugin {
        plugin: plugin.to_owned(),
        action: action.to_owned(),
        params: [("lang".to_owned(), Value::Str("en".to_owned()))].into(),
    }
}

/// Two menus. `main` (hotkey Ctrl+Alt+Space, 8 equal slots, slot `i` centred at `45 * i`
/// degrees): 0 `s0` run; 1 `s1` run; 2 `more` submenu of `sub0..sub3` (and `sub2` a nested
/// submenu `deep0..3`); 3 `dim` disabled; 4 `plug` plugin `demo`; 5 `keys` keys; 6 `text` text;
/// 7 `q` run with quick key `q`. `other` (Ctrl+Alt+O) has 4 run slots.
pub fn std_config() -> Config {
    let deep = ActionSpec::Submenu {
        items: (0..4)
            .map(|i| slot(&format!("deep{i}"), run(&format!("deep{i}.exe"))))
            .collect(),
    };
    let sub_items: Vec<Slot> = (0..4)
        .map(|i| {
            if i == 2 {
                slot("sub2", deep.clone())
            } else {
                slot(&format!("sub{i}"), run(&format!("sub{i}.exe")))
            }
        })
        .collect();
    let mut dim = slot("dim", run("never.exe"));
    dim.disabled = Some("no variant for this system".to_owned());
    let mut q = slot("q", run("q.exe"));
    q.quick_key = Some("q".to_owned());
    let slots = vec![
        slot("s0", run("s0.exe")),
        slot("s1", run("s1.exe")),
        slot("more", ActionSpec::Submenu { items: sub_items }),
        dim,
        slot("plug", plugin_action("demo", "act")),
        slot(
            "keys",
            ActionSpec::Keys {
                keys: "Ctrl+Shift+T".to_owned(),
            },
        ),
        slot(
            "text",
            ActionSpec::Text {
                text: "hello".to_owned(),
            },
        ),
        q,
    ];
    let main = Menu {
        hotkey: Some("Ctrl+Alt+Space".to_owned()),
        slots,
        ..Menu::default()
    };
    let other = Menu {
        hotkey: Some("Ctrl+Alt+O".to_owned()),
        slots: (0..4)
            .map(|i| slot(&format!("o{i}"), run(&format!("o{i}.exe"))))
            .collect(),
        ..Menu::default()
    };
    let mut cfg = Config::default();
    cfg.menus.insert("main".to_owned(), main);
    cfg.menus.insert("other".to_owned(), other);
    cfg
}

pub fn builtin(name: Builtin, scope: Option<&str>) -> ActionSpec {
    ActionSpec::Builtin {
        name,
        scope: scope.map(str::to_owned),
    }
}

pub fn arc(cfg: Config) -> Arc<Config> {
    Arc::new(cfg)
}

/// Every capability combination of design section 9: key capture mode x hotkey release x cursor
/// position (8 profiles). Each is labelled for failure messages.
pub fn caps_matrix() -> Vec<(String, Capabilities)> {
    let mut out = Vec::new();
    for mode in [KeyCaptureMode::Passive, KeyCaptureMode::TakesFocus] {
        for release in [true, false] {
            for cursor in [true, false] {
                let caps = Capabilities {
                    hotkey_release: release,
                    cursor_position: cursor,
                    key_capture: mode,
                    ..Capabilities::default()
                };
                out.push((format!("{mode:?}/release={release}/cursor={cursor}"), caps));
            }
        }
    }
    out
}

/// Small readability helper on `Capabilities` for tests.
pub trait CapsExt {
    fn raw_input_available(&self) -> bool;
}

impl CapsExt for Capabilities {
    fn raw_input_available(&self) -> bool {
        self.raw_input
    }
}

/// Runs `f` once per capability profile; a failure names the profile.
pub fn each_caps(f: impl Fn(Capabilities)) {
    for (label, caps) in caps_matrix() {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(caps)));
        if let Err(e) = r {
            eprintln!("scenario failed under capabilities: {label}");
            std::panic::resume_unwind(e);
        }
    }
}
