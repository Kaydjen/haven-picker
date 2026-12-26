//! `Tray`: a `StatusNotifierItem` with a `com.canonical.dbusmenu` menu, and notifications, all
//! over the session bus. The item is registered again whenever the watcher gets a new owner.

use std::collections::HashMap;
use std::process;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use haven_api::{
    PlatformEvent, PluginId, Sink, ToastKind, Tray, TrayCommand, TrayLevel, TrayStatus,
};
use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator, connection};
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, Structure, Value};

use crate::events::Events;

const THREAD_NAME: &str = "haven-tray";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
/// For a process that waits to end: a desktop without notifications must not hold it.
const NOTIFY_PATIENCE: Duration = Duration::from_secs(3);
const ICON_SIZES: [i32; 4] = [22, 32, 48, 64];
/// The menu id of the first plugin; the fixed entries are below.
const PLUGIN_BASE: i32 = 100;

/// Width, height and ARGB32 pixels in network byte order.
type Pixmap = (i32, i32, Vec<u8>);
type Properties = HashMap<String, Value<'static>>;
/// One node of the menu: its id, properties and children.
type Node = (i32, Properties, Vec<Value<'static>>);

/// The app picture with the dot of the level, in every size of `ICON_SIZES`: the host takes
/// the one that suits its panel.
fn icons(level: TrayLevel) -> Vec<Pixmap> {
    ICON_SIZES
        .into_iter()
        .map(|size| {
            let mut pixels = haven_icon::tray(level, size.unsigned_abs());
            // RGBA to ARGB.
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.rotate_right(1);
            }
            (size, size, pixels)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    /// The line that says what is wrong.
    Status(String),
    Separator,
    Command(String, TrayCommand),
}

/// What the item and its menu show.
struct Model {
    status: TrayStatus,
    revision: u32,
    /// Every plugin that was ever restartable: its place is its menu id, so that a click on a
    /// menu that has just changed cannot restart another one.
    plugins: Vec<PluginId>,
}

impl Model {
    fn new() -> Self {
        Self {
            status: TrayStatus {
                level: TrayLevel::Ok,
                tooltip: String::new(),
                restartable: Vec::new(),
                paused_by_hand: false,
            },
            revision: 1,
            plugins: Vec::new(),
        }
    }

    fn set(&mut self, status: &TrayStatus) {
        for plugin in &status.restartable {
            if !self.plugins.contains(plugin) {
                self.plugins.push(plugin.clone());
            }
        }
        self.status = status.clone();
    }

    fn entries(&self) -> Vec<(i32, Entry)> {
        let command = |label: &str, command| Entry::Command(label.to_owned(), command);
        let mut entries = Vec::new();
        if !self.status.tooltip.is_empty() {
            entries.push((1, Entry::Status(self.status.tooltip.clone())));
            entries.push((2, Entry::Separator));
        }
        // 9 and 10: two ids, so that a click on a menu that has just changed cannot do the
        // opposite of what it said
        entries.push(if self.status.paused_by_hand {
            (10, command("Resume haven", TrayCommand::Resume))
        } else {
            (9, command("Pause haven", TrayCommand::Pause))
        });
        entries.extend([
            (3, command("Settings", TrayCommand::OpenConfig)),
            (4, command("Config reference", TrayCommand::ConfigReference)),
            (5, command("Reload", TrayCommand::Reload)),
            (6, command("Show log", TrayCommand::ShowLog)),
        ]);
        for plugin in &self.status.restartable {
            if let Some((id, _)) = (PLUGIN_BASE..)
                .zip(&self.plugins)
                .find(|(_, p)| *p == plugin)
            {
                let label = format!("Restart plugin {plugin}");
                entries.push((
                    id,
                    command(&label, TrayCommand::RestartPlugin(plugin.clone())),
                ));
            }
        }
        entries.push((7, Entry::Separator));
        entries.push((8, command("Quit", TrayCommand::Quit)));
        entries
    }

    fn command(&self, id: i32) -> Option<TrayCommand> {
        self.entries().into_iter().find_map(|entry| match entry {
            (found, Entry::Command(_, command)) if found == id => Some(command),
            _ => None,
        })
    }
}

fn properties(entry: &Entry) -> Properties {
    // A single underscore would mark the next letter as the shortcut.
    let label = |text: &str| ("label".to_owned(), Value::from(text.replace('_', "__")));
    match entry {
        Entry::Status(text) => {
            HashMap::from([label(text), ("enabled".to_owned(), Value::from(false))])
        }
        Entry::Separator => HashMap::from([("type".to_owned(), Value::from("separator"))]),
        Entry::Command(text, _) => HashMap::from([label(text)]),
    }
}

fn root_properties() -> Properties {
    HashMap::from([("children-display".to_owned(), Value::from("submenu"))])
}

type Shared = Arc<Mutex<Model>>;

fn lock(model: &Shared) -> MutexGuard<'_, Model> {
    model.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Item {
    model: Shared,
}

#[allow(
    clippy::unused_self,
    clippy::unnecessary_literal_bound,
    reason = "the bus calls methods of an object"
)]
#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "haven"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "haven"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<Pixmap> {
        icons(lock(&self.model).status.level)
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<Pixmap>, String, String) {
        // The text may be read as markup.
        let text = escape(&lock(&self.model).status.tooltip);
        (String::new(), Vec::new(), "haven".to_owned(), text)
    }

    /// A left click opens the menu as well.
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    // haven has nothing of its own to do on these: a click opens the menu.
    fn activate(&self, x: i32, y: i32) {
        let _ = (x, y);
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        let _ = (x, y);
    }

    fn context_menu(&self, x: i32, y: i32) {
        let _ = (x, y);
    }

    fn scroll(&self, delta: i32, orientation: &str) {
        let _ = (delta, orientation);
    }
}

struct Menu {
    model: Shared,
    events: Arc<Events>,
}

impl Menu {
    fn clicked(&self, id: i32, event: &str) {
        if event != "clicked" {
            return;
        }
        let command = lock(&self.model).command(id);
        if let Some(command) = command {
            self.events.post(PlatformEvent::Tray {
                command,
                at: self.events.now(),
            });
        }
    }
}

#[allow(
    clippy::unused_self,
    clippy::unnecessary_literal_bound,
    reason = "the bus calls methods of an object"
)]
#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> (u32, Node) {
        // Every property is always given.
        drop(property_names);
        let model = lock(&self.model);
        let node = if parent_id == 0 {
            let children = if recursion_depth == 0 {
                Vec::new()
            } else {
                model
                    .entries()
                    .iter()
                    .map(|(id, entry)| {
                        let child: Node = (*id, properties(entry), Vec::new());
                        Value::from(Structure::from(child))
                    })
                    .collect()
            };
            (0, root_properties(), children)
        } else {
            let found = model.entries().into_iter().find(|(id, _)| *id == parent_id);
            let props = found
                .map(|(_, entry)| properties(&entry))
                .unwrap_or_default();
            (parent_id, props, Vec::new())
        };
        (model.revision, node)
    }

    /// No ids means all of them.
    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, Properties)> {
        drop(property_names);
        let entries = lock(&self.model).entries();
        std::iter::once((0, root_properties()))
            .chain(entries.iter().map(|(id, entry)| (*id, properties(entry))))
            .filter(|(id, _)| ids.is_empty() || ids.contains(id))
            .collect()
    }

    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<Value<'static>> {
        self.get_group_properties(vec![id], Vec::new())
            .pop()
            .and_then(|(_, mut props)| props.remove(name))
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(format!("no property {name}")))
    }

    fn event(&self, id: i32, event_id: &str, data: Value<'_>, timestamp: u32) {
        let _ = (data, timestamp);
        self.clicked(id, event_id);
    }

    fn event_group(&self, events: Vec<(i32, String, Value<'_>, u32)>) -> Vec<i32> {
        for (id, event, ..) in events {
            self.clicked(id, &event);
        }
        Vec::new()
    }

    fn about_to_show(&self, id: i32) -> bool {
        let _ = id;
        false
    }

    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        drop(ids);
        (Vec::new(), Vec::new())
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn register(bus: &Connection, name: &str) {
    let done = bus.call_method(
        Some(WATCHER),
        "/StatusNotifierWatcher",
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        &name,
    );
    if let Err(e) = done {
        tracing::debug!(target: "tray", "no tray to show the icon in: {e}");
    }
}

/// Puts the item and its menu on the bus and keeps it registered.
fn serve(model: &Shared, events: &Arc<Events>) -> zbus::Result<Connection> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", process::id());
    let bus = connection::Builder::session()?
        .serve_at(
            ITEM_PATH,
            Item {
                model: Arc::clone(model),
            },
        )?
        .serve_at(
            MENU_PATH,
            Menu {
                model: Arc::clone(model),
                events: Arc::clone(events),
            },
        )?
        .name(name.clone())?
        .build()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, WATCHER)?
        .build();
    // Listening before the first registration, so no new watcher is missed.
    let owners = MessageIterator::for_match_rule(rule, &bus, Some(16))?;
    let connection = bus.clone();
    thread::Builder::new()
        .name(THREAD_NAME.into())
        .spawn(move || {
            register(&connection, &name);
            for message in owners {
                let Ok(message) = message else { break };
                let body = message.body();
                if let Ok((_, _, owner)) = body.deserialize::<(&str, &str, &str)>()
                    && !owner.is_empty()
                {
                    register(&connection, &name);
                }
            }
            tracing::warn!(target: "tray", "the session bus is gone: no tray icon any more");
        })?;
    Ok(bus)
}

fn notify(bus: &Connection, kind: ToastKind, text: &str) -> zbus::Result<()> {
    let urgency: u8 = match kind {
        ToastKind::Info => 0,
        ToastKind::Warning => 1,
        ToastKind::Error => 2,
    };
    let actions: [&str; 0] = [];
    let hints = HashMap::from([("urgency", Value::from(urgency))]);
    bus.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            "haven",
            0u32,
            "",
            "haven",
            escape(text),
            &actions[..],
            hints,
            -1i32,
        ),
    )?;
    Ok(())
}

/// One error notification, for a process without a tray (the guard).
pub fn notify_user(text: &str) -> Result<(), String> {
    connection::Builder::session()
        .and_then(|b| b.method_timeout(NOTIFY_PATIENCE).build())
        .and_then(|bus| notify(&bus, ToastKind::Error, text))
        .map_err(|e| e.to_string())
}

/// Tells the programs of KDE that icon files have changed: they keep a picture they have once
/// shown, whatever happens to its file.
pub fn icons_changed() -> Result<(), String> {
    let tell = || {
        let bus = connection::Builder::session()?.method_timeout(NOTIFY_PATIENCE).build()?;
        // One signal for each group of icons: desktop, toolbar, main toolbar, small, panel, dialog.
        (0i32..6).try_for_each(|group| {
            let to = None::<&str>;
            bus.emit_signal(to, "/KIconLoader", "org.kde.KIconLoader", "iconChanged", &group)
        })
    };
    tell().map_err(|e: zbus::Error| e.to_string())
}

pub struct LinuxTray {
    events: Arc<Events>,
    model: Shared,
    /// None when there is no session bus: then there is no icon.
    bus: Option<Connection>,
}

impl LinuxTray {
    /// Shows the icon.
    pub(crate) fn new(events: Arc<Events>) -> Self {
        let model = Arc::new(Mutex::new(Model::new()));
        let bus = serve(&model, &events)
            .inspect_err(|e| tracing::warn!(target: "tray", "no tray icon: {e}"))
            .ok();
        Self { events, model, bus }
    }

    fn signal<B>(&self, path: &str, interface: &str, name: &str, body: &B)
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        let Some(bus) = &self.bus else { return };
        if let Err(e) = bus.emit_signal(None::<&str>, path, interface, name, body) {
            tracing::warn!(target: "tray", "the tray is not told of a change: {e}");
        }
    }
}

impl Tray for LinuxTray {
    fn attach(&self, sink: Arc<dyn Sink>) {
        self.events.attach(sink);
    }

    fn set_status(&self, status: &TrayStatus) {
        let (icon, tooltip, menu, revision) = {
            let mut model = lock(&self.model);
            let icon = model.status.level != status.level;
            let tooltip = model.status.tooltip != status.tooltip;
            let menu = tooltip
                || model.status.restartable != status.restartable
                || model.status.paused_by_hand != status.paused_by_hand;
            model.set(status);
            model.revision += u32::from(menu);
            (icon, tooltip, menu, model.revision)
        };
        if icon {
            self.signal(ITEM_PATH, ITEM_INTERFACE, "NewIcon", &());
        }
        if tooltip {
            self.signal(ITEM_PATH, ITEM_INTERFACE, "NewToolTip", &());
        }
        if menu {
            self.signal(
                MENU_PATH,
                MENU_INTERFACE,
                "LayoutUpdated",
                &(revision, 0i32),
            );
        }
    }

    fn balloon(&self, kind: ToastKind, text: &str) {
        let Some(bus) = self.bus.clone() else {
            tracing::warn!(target: "tray", "no session bus, notification not shown: {text}");
            return;
        };
        let text = text.to_owned();
        // The notification service may take its time to answer.
        let sent = thread::Builder::new()
            .name("haven-notify".into())
            .spawn(move || {
                if let Err(e) = notify(&bus, kind, &text) {
                    tracing::warn!(target: "tray", "notification not shown ({e}): {text}");
                }
            });
        if let Err(e) = sent {
            tracing::warn!(target: "tray", "notification not shown: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(pixels: &[u8], width: i32, x: i32, y: i32) -> &[u8] {
        &pixels[((y * width + x) * 4) as usize..][..4]
    }

    #[test]
    fn the_icon_is_the_argb_picture_in_several_sizes_with_a_dot_for_trouble() {
        for (level, dot) in [
            (TrayLevel::Ok, None),
            (TrayLevel::Degraded, Some([255, 230, 170, 40])),
            (TrayLevel::Failed, Some([255, 220, 60, 60])),
        ] {
            let all = icons(level);
            let sizes: Vec<_> = all.iter().map(|(w, h, _)| (*w, *h)).collect();
            assert_eq!(sizes, [(22, 22), (32, 32), (48, 48), (64, 64)]);
            for (size, _, pixels) in all {
                let plain = haven_icon::rgba(size.unsigned_abs());
                assert_eq!(pixels.len(), plain.len());
                assert_eq!(pixel(&pixels, size, 0, 0)[0], 0, "transparent corner");
                // The middle of the picture is never covered.
                let half = size / 2;
                let [r, g, b, a] = pixel(&plain, size, half, half) else {
                    panic!("four bytes")
                };
                assert_eq!(pixel(&pixels, size, half, half), [*a, *r, *g, *b]);
                // The middle of the dot, in the lower right.
                let at = size * 3 / 4;
                let [r, g, b, a] = pixel(&plain, size, at, at) else {
                    panic!("four bytes")
                };
                let wanted = dot.unwrap_or([*a, *r, *g, *b]);
                assert_eq!(pixel(&pixels, size, at, at), wanted, "{size}");
            }
        }
    }

    fn labels(model: &Model) -> Vec<String> {
        model
            .entries()
            .iter()
            .map(|(_, entry)| match entry {
                Entry::Status(text) => format!("({text})"),
                Entry::Separator => "-".to_owned(),
                Entry::Command(label, _) => label.clone(),
            })
            .collect()
    }

    fn status(tooltip: &str, restartable: &[&str]) -> TrayStatus {
        TrayStatus {
            level: TrayLevel::Degraded,
            tooltip: tooltip.into(),
            restartable: restartable.iter().map(|p| PluginId::new(*p)).collect(),
            paused_by_hand: false,
        }
    }

    #[test]
    fn the_menu_has_the_status_line_and_a_restart_per_plugin() {
        let mut model = Model::new();
        assert_eq!(
            labels(&model),
            [
                "Pause haven",
                "Settings",
                "Config reference",
                "Reload",
                "Show log",
                "-",
                "Quit"
            ]
        );
        model.set(&status("a: stopped; b: stopped", &["a", "b"]));
        assert_eq!(
            labels(&model),
            [
                "(a: stopped; b: stopped)",
                "-",
                "Pause haven",
                "Settings",
                "Config reference",
                "Reload",
                "Show log",
                "Restart plugin a",
                "Restart plugin b",
                "-",
                "Quit"
            ]
        );
    }

    #[test]
    fn a_pause_by_hand_turns_pause_into_resume() {
        let mut model = Model::new();
        assert_eq!(model.command(9), Some(TrayCommand::Pause));
        assert_eq!(model.command(10), None);
        model.set(&TrayStatus {
            paused_by_hand: true,
            ..status("paused by hand", &[])
        });
        assert_eq!(labels(&model)[..3], ["(paused by hand)", "-", "Resume haven"]);
        assert_eq!(model.command(10), Some(TrayCommand::Resume));
        assert_eq!(model.command(9), None, "a late click does not pause again");
        model.set(&status("paused for a full-screen program", &[]));
        assert_eq!(model.command(9), Some(TrayCommand::Pause));
    }

    #[test]
    fn a_menu_id_keeps_its_meaning() {
        let mut model = Model::new();
        model.set(&status("x", &["a", "b"]));
        let restart = |p: &str| Some(TrayCommand::RestartPlugin(PluginId::new(p)));
        assert_eq!(model.command(101), restart("b"));
        model.set(&status("x", &["b"]));
        assert_eq!(model.command(101), restart("b"));
        assert_eq!(model.command(100), None, "gone from the menu");
        assert_eq!(model.command(8), Some(TrayCommand::Quit));
        assert_eq!(model.command(1), None, "the status line does nothing");
    }

    #[test]
    fn an_underscore_in_a_label_stays_one() {
        let props = properties(&Entry::Status("my_plugin: off".into()));
        assert_eq!(props["label"], Value::from("my__plugin: off"));
    }
}
