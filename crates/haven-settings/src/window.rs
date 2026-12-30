//! The Slint window: a thread of its own reads and writes, this one draws.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use haven_api::Os;
use haven_config::io::ConfigDirs;
use haven_ui::Theme;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::editor_wheel::EditPainter;
use crate::icons;
use crate::preview::{Painter, Picture};
use crate::single::{self, Claim};
use crate::state::{App, PreviewSpec, UiEvent, offers_undo};
use crate::view::{Item, Page, PreviewKind, View};
use crate::{Doc, FAILURE_FILE, Host, Options};

#[allow(
    clippy::all,
    clippy::pedantic,
    unsafe_code,
    unused_qualifications,
    clippy::unwrap_used
)]
mod ui {
    slint::include_modules!();
}

/// How often the file and haven's state are looked at without being told.
const TICK: Duration = Duration::from_secs(3);
/// The title of the small window, by which the list of windows tells the two apart.
#[cfg(target_os = "linux")]
const FLOAT_TITLE: &str = "haven wheel";
const FONT: &str = if cfg!(windows) {
    "Segoe UI"
} else {
    "Noto Sans"
};
const WATCH_DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("cannot open the window: {0}")]
    Window(#[from] slint::PlatformError),
    #[error("cannot start the thread that reads config.toml: {0}")]
    Thread(std::io::Error),
}

enum Msg {
    Ui(UiEvent),
    /// The page a second start asked for.
    Raise(String),
    FileChanged,
    /// The side of the preview in pixels.
    Side(u32),
    /// The same of the small window.
    FloatSide(u32),
    /// The user wants the window gone.
    CloseAsked,
    /// What the file dialog answered.
    Chosen(Result<Option<PathBuf>, String>),
    /// Another program asks the window to close; nothing unsaved is dropped for it.
    Dismiss,
    Close,
}

/// What the reading thread sends to the window.
struct Shown {
    view: View,
    toast: Option<String>,
    picture: Option<Picture>,
    /// The wheel of the small window.
    float: Option<Picture>,
    mock: Option<Theme>,
}

/// Pixels of each side of the app picture given to the window.
const PICTURE_SIZE: u32 = 64;

thread_local! {
    /// The small window with the wheel; made when it is first asked for.
    static FLOAT: RefCell<Option<ui::FloatWindow>> = const { RefCell::new(None) };
}

/// Opens the window and returns when it is closed; at once when a window of the instance is
/// open already.
pub fn run(options: &Options, host: Box<dyn Host>) -> Result<(), RunError> {
    let socket = format!("{}-settings", options.instance);
    let page = options.page.map_or("", Page::name);
    let failure = ConfigDirs::new(&options.config_dir)
        .state_dir()
        .join(FAILURE_FILE);
    let guard = match single::claim(&socket, page) {
        Claim::Told => return Ok(()),
        Claim::Window(guard) => guard,
    };
    let _ = std::fs::remove_file(&failure);
    note_panics(failure.clone());
    let done = open(options, host, guard);
    if let Err(e) = &done {
        note(&failure, &e.to_string());
    }
    done
}

fn note(file: &Path, why: &str) {
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(file, why);
}

/// The window has no console when haven starts it.
fn note_panics(file: PathBuf) {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        note(&file, &info.to_string());
        usual(info);
    }));
}

fn open(
    options: &Options,
    host: Box<dyn Host>,
    guard: Option<single::Guard>,
) -> Result<(), RunError> {
    let window = ui::SettingsWindow::new()?;
    // The name the taskbar finds the window's entry and picture by.
    let _ = slint::set_xdg_app_id("haven");
    window.set_app_picture(app_picture());
    window.global::<ui::Look>().set_font(FONT.into());

    let (send, receive) = mpsc::channel();
    wire(&window, &send);
    window.global::<ui::Pictures>().set_list(model(pictures()));

    let worker = {
        let weak = window.as_weak();
        let dirs = ConfigDirs::new(&options.config_dir);
        let send = send.clone();
        let page = options.page;
        thread::Builder::new()
            .name("settings-file".into())
            .spawn(move || work(dirs, host, page, &receive, &send, &weak))
            .map_err(RunError::Thread)?
    };
    let _server = guard.and_then(|g| {
        let send = send.clone();
        let weak = window.as_weak();
        g.serve(move |page| {
            if page == single::CLOSE {
                let send = send.clone();
                // As the close button does: what was typed last goes first.
                let _ = weak.upgrade_in_event_loop(move |window| {
                    window.global::<ui::Act>().invoke_flush();
                    let _ = send.send(Msg::Dismiss);
                });
            } else {
                let _ = send.send(Msg::Raise(page.to_owned()));
            }
        })
        .ok()
    });

    {
        let weak = window.as_weak();
        let send = send.clone();
        window.window().on_close_requested(move || {
            if let Some(window) = weak.upgrade() {
                window.global::<ui::Act>().invoke_flush();
            }
            // The thread that writes says whether something would be lost.
            if send.send(Msg::CloseAsked).is_err() {
                let _ = slint::quit_event_loop();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
    }
    window.show()?;
    slint::run_event_loop_until_quit()?;
    // What was typed last is written before the process ends.
    let _ = send.send(Msg::Close);
    let _ = worker.join();
    FLOAT.take();
    Ok(())
}

/// The pictures haven brings, after "no picture".
fn pictures() -> Vec<ui::Picture> {
    const NAMES: [&str; 13] = [
        "app",
        "terminal",
        "folder",
        "globe",
        "star",
        "search",
        "settings",
        "clipboard",
        "keyboard",
        "calc",
        "back",
        "reload",
        "quit",
    ];
    let drawn = NAMES.iter().filter_map(|name| {
        let svg = haven_ui::icons::builtin(name)?;
        let pixmap = haven_ui::icons::rasterize(svg.as_bytes(), 44)?;
        let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            pixmap.data(),
            pixmap.width(),
            pixmap.height(),
        );
        Some(ui::Picture {
            id: text(&format!("builtin:{name}")),
            name: text(name),
            picture: slint::Image::from_rgba8_premultiplied(buffer),
        })
    });
    std::iter::once(ui::Picture {
        id: text(""),
        name: text("none"),
        picture: slint::Image::default(),
    })
    .chain(drawn)
    .collect()
}

fn wire(window: &ui::SettingsWindow, send: &Sender<Msg>) {
    wire_commands(&window.global::<ui::Act>(), send);
    let send = send.clone();
    let weak = window.as_weak();
    window.on_preview_sized(move || {
        let Some(window) = weak.upgrade() else { return };
        let side = window.get_preview_side() * window.window().scale_factor();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let side = side.round().max(0.0) as u32;
        let _ = send.send(Msg::Side(side));
    });
}

fn wire_commands(act: &ui::Act<'_>, send: &Sender<Msg>) {
    let send = send.clone();
    act.on_command(move |name, id, value| {
        // A button of a banner names command and target in one word.
        let command = match name.split_once(':') {
            Some((name, id)) => UiEvent::new(name, id, &value),
            None => UiEvent::new(&name, &id, &value),
        };
        let _ = send.send(Msg::Ui(command));
    });
}

/// For the title bar where the system takes it from the window, and for the side column.
fn app_picture() -> slint::Image {
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(PICTURE_SIZE, PICTURE_SIZE);
    pixels
        .make_mut_bytes()
        .copy_from_slice(&haven_icon::rgba(PICTURE_SIZE));
    slint::Image::from_rgba8(pixels)
}

/// The small window with the wheel. Closing it puts the wheel back.
fn new_float(send: &Sender<Msg>) -> Result<ui::FloatWindow, slint::PlatformError> {
    let float = ui::FloatWindow::new()?;
    float.global::<ui::Look>().set_font(FONT.into());
    float.set_app_picture(app_picture());
    wire_commands(&float.global::<ui::Act>(), send);
    {
        let send = send.clone();
        let weak = float.as_weak();
        float.on_sized(move || {
            let Some(float) = weak.upgrade() else { return };
            let side = float.get_side() * float.window().scale_factor();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let side = side.round().max(0.0) as u32;
            let _ = send.send(Msg::FloatSide(side));
        });
    }
    // The desktop keeps the release that ends a drag, so the button counts as held and the
    // mouse leaving would go unnoticed.
    float.window().on_winit_window_event(|window, event| {
        if matches!(event, winit::event::WindowEvent::CursorLeft { .. }) {
            let _ = window.dispatch_event_with_result(slint::platform::WindowEvent::PointerExited);
        }
        EventResult::Propagate
    });
    let send = send.clone();
    float.window().on_close_requested(move || {
        let _ = send.send(Msg::Ui(UiEvent::new("float", "", "off")));
        slint::CloseRequestResponse::KeepWindowShown
    });
    Ok(float)
}

/// Shows or hides the small window; a window that is dragged about is left where it is.
fn set_floating(on: bool, menu: &str, send: &Sender<Msg>) {
    FLOAT.with_borrow_mut(|slot| {
        if !on {
            if let Some(float) = slot.take() {
                let _ = float.hide();
            }
            return;
        }
        if slot.is_none() {
            let Ok(float) = new_float(send) else { return };
            if float.show().is_err() {
                return;
            }
            float.invoke_sized();
            #[cfg(target_os = "linux")]
            thread::spawn(|| crate::raise::keep_above(FLOAT_TITLE));
            *slot = Some(float);
        }
        if let Some(float) = slot {
            float.set_menu(text(menu));
        }
    });
}

fn work(
    dirs: ConfigDirs,
    host: Box<dyn Host>,
    page: Option<Page>,
    receive: &Receiver<Msg>,
    send: &Sender<Msg>,
    window: &slint::Weak<ui::SettingsWindow>,
) {
    let os = Os::current();
    let folder = dirs.config_file().parent().map(Path::to_path_buf);
    let mut app = App::new(Doc::open(dirs, os), host, os);
    if let Some(page) = page {
        app.show(page);
    }

    // Kept alive as long as the window; without it the tick still looks.
    let _watcher = folder.as_deref().and_then(|folder| {
        let (watcher, events) = haven_config::io::watch(folder, WATCH_DEBOUNCE).ok()?;
        let send = send.clone();
        thread::Builder::new()
            .name("settings-watch".into())
            .spawn(move || {
                for _ in events {
                    if send.send(Msg::FileChanged).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(watcher)
    });

    let mut painter = Painter::new(folder.clone(), os);
    // Made when a menu page is first drawn.
    let mut edit_painter = None;
    let mut side = 0;
    let mut drawn: Option<(PreviewSpec, u32)> = None;
    let mut float_side = 0;
    let mut float_drawn: Option<(PreviewSpec, u32)> = None;
    let mut last: Option<View> = None;
    let mut ticked = Instant::now();
    loop {
        let mut toast = None;
        let mut raise = false;
        let mut waiting = match receive.recv_timeout(TICK.saturating_sub(ticked.elapsed())) {
            Ok(msg) => vec![msg],
            Err(RecvTimeoutError::Timeout) => Vec::new(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        waiting.extend(receive.try_iter());
        let mut close = false;
        let mut leave = false;
        let mut messages = waiting.into_iter().peekable();
        while let Some(msg) = messages.next() {
            match msg {
                // Only the last place of a slider or the pointer matters.
                Msg::Ui(c)
                    if matches!(c.name.as_str(), "slide" | "pointer" | "wheel-drag" | "wheel-hover")
                        && matches!(messages.peek(), Some(Msg::Ui(n)) if n.name == c.name) => {}
                Msg::Ui(c) if c.name == "close-anyway" => leave = true,
                Msg::Ui(c) if c.name == "choose-program" => {
                    if let Some(picker) = app.choose_program(&c.id) {
                        // On a thread of its own: the window goes on while the dialog is open.
                        let send = send.clone();
                        thread::spawn(move || send.send(Msg::Chosen(picker())));
                    }
                }
                Msg::Chosen(answer) => toast = app.program_chosen(answer).or(toast),
                Msg::Ui(c) => toast = app.command(&c).or(toast),
                Msg::CloseAsked => {
                    if app.ask_close() {
                        leave = true;
                    } else {
                        toast = Some("Not closed: something is not saved.".to_owned());
                    }
                }
                Msg::Dismiss => {
                    if app.nothing_unsaved() {
                        leave = true;
                    } else {
                        toast = Some("Not closed: something is not saved.".to_owned());
                    }
                }
                Msg::Raise(page) => {
                    if let Some(page) = Page::from_name(&page) {
                        app.show(page);
                    }
                    raise = true;
                }
                Msg::FileChanged => toast = app.file_changed().or(toast),
                Msg::Side(new) => side = new,
                Msg::FloatSide(new) => float_side = new,
                Msg::Close => close = true,
            }
        }
        if close {
            app.stop_recording();
            return;
        }
        if leave {
            app.stop_recording();
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
            continue;
        }
        if ticked.elapsed() >= TICK {
            ticked = Instant::now();
            toast = app.file_changed().or(toast);
            app.refresh();
            app.keep_recording();
        }

        let view = app.view();
        let spec = app.preview().filter(|s| {
            !view.floating || !matches!(s.kind, PreviewKind::Try | PreviewKind::Wheel)
        });
        let mut picture = None;
        let mut mock = None;
        let wanted = spec.clone().map(|s| (s, side));
        if wanted != drawn {
            if let Some((spec, side)) = &wanted {
                match spec.kind {
                    PreviewKind::Try | PreviewKind::Wheel | PreviewKind::Float => {
                        picture = painter.draw(spec, *side);
                    }
                    PreviewKind::Edit => {
                        picture = edit_painter
                            .get_or_insert_with(|| EditPainter::new(folder.clone(), os))
                            .draw(spec, *side);
                    }
                    PreviewKind::Field | PreviewKind::Pinned => {
                        mock = haven_config::parse(&spec.text, os)
                            .ok()
                            .map(|p| Theme::resolve(&p.config.theme));
                    }
                }
            }
            drawn = wanted;
        }
        let float_wanted = app.float_preview().map(|s| (s, float_side));
        let mut float = None;
        if float_wanted != float_drawn {
            if let Some((spec, side)) = &float_wanted {
                float = painter.draw(spec, *side);
            }
            float_drawn = float_wanted;
        }
        if last.as_ref() == Some(&view)
            && toast.is_none()
            && picture.is_none()
            && float.is_none()
            && mock.is_none()
            && !raise
        {
            continue;
        }
        let changed = last.as_ref() != Some(&view);
        last = Some(view.clone());
        let shown = Shown {
            view,
            toast,
            picture,
            float,
            mock,
        };
        let floating = (
            shown.view.floating,
            float_drawn
                .as_ref()
                .and_then(|(s, _)| s.menu.clone())
                .unwrap_or_default(),
        );
        let to_float = send.clone();
        let sent = window.upgrade_in_event_loop(move |window| {
            set_floating(floating.0, &floating.1, &to_float);
            apply(&window, shown, changed);
            if raise {
                bring_forward(&window);
            }
        });
        if sent.is_err() {
            return;
        }
    }
}

fn bring_forward(window: &ui::SettingsWindow) {
    let window = window.window();
    window.set_minimized(false);
    #[cfg(target_os = "linux")]
    if crate::raise::activate_own(FLOAT_TITLE) {
        return;
    }
    // A window shown anew is put in front.
    let _ = window.hide();
    let _ = window.show();
}

fn text(s: &str) -> SharedString {
    SharedString::from(s)
}

fn color(argb: u32) -> slint::Color {
    slint::Color::from_argb_encoded(argb)
}

fn options(list: &[(String, String)]) -> Vec<ui::Opt> {
    list.iter()
        .map(|(id, label)| ui::Opt {
            id: text(id),
            label: text(label),
            icon: icons::button(id).into(),
        })
        .collect()
}

fn item(item: &Item, old: Option<&ui::Item>) -> ui::Item {
    let new = options(&item.options);
    // The same list stays the same model, so that its buttons keep the focus.
    let options = match old {
        Some(old) if old.options.iter().eq(new.iter().cloned()) => old.options.clone(),
        _ => ModelRc::new(VecModel::from(new)),
    };
    #[allow(clippy::cast_possible_truncation)]
    let number = |n: f64| n as f32;
    ui::Item {
        kind: text(item.kind.name()),
        id: text(&item.id),
        control: text(item.control.name()),
        label: text(&item.label),
        desc: text(&item.desc),
        group: text(&item.group),
        icon: icons::of(item).into(),
        back: text(&item.back),
        value: text(&item.value),
        value2: text(&item.value2),
        on: item.on,
        number: number(item.number),
        lo: number(item.lo),
        hi: number(item.hi),
        step: number(item.step),
        unit: text(&item.unit),
        options,
        swatch: color(item.colour),
        error: text(&item.error),
        hit: item.hit,
        first: item.first,
        last: item.last,
        in_file: item.in_file,
    }
}

/// Brings the rows of the window up to date. A row that stays on the page keeps
/// what was built for it, so the keyboard stays where it was while the rows
/// around it change.
fn set_items(window: &ui::SettingsWindow, items: &[Item], stays: bool) {
    let model = window.get_items();
    let rows = model
        .as_any()
        .downcast_ref::<VecModel<ui::Item>>()
        .filter(|_| stays);
    let Some(rows) = rows else {
        let rows: Vec<ui::Item> = items.iter().map(|i| item(i, None)).collect();
        window.set_items(ModelRc::new(VecModel::from(rows)));
        return;
    };
    let same = |at: usize, new: &Item| {
        rows.row_data(at)
            .is_some_and(|old| old.kind == new.kind.name() && old.id == new.id.as_str())
    };
    let (old, new) = (rows.row_count(), items.len());
    let head = (0..old.min(new)).take_while(|&i| same(i, &items[i])).count();
    let tail = (0..old.min(new) - head)
        .take_while(|&i| same(old - 1 - i, &items[new - 1 - i]))
        .count();
    for _ in head..old - tail {
        rows.remove(head);
    }
    for (i, added) in items.iter().enumerate().take(new - tail).skip(head) {
        rows.insert(i, item(added, None));
    }
    for i in (0..head).chain(new - tail..new) {
        let old = rows.row_data(i);
        let now = item(&items[i], old.as_ref());
        if old.as_ref() != Some(&now) {
            rows.set_row_data(i, now);
        }
    }
}

/// Left alone while they stay the same, so that a button keeps the keyboard.
fn set_banners(window: &ui::SettingsWindow, view: &View) {
    let banners: Vec<ui::Banner> = view
        .banners
        .iter()
        .map(|b| {
            let (command, id) = b.command.split_once(':').unwrap_or((&b.command, ""));
            ui::Banner {
                text: text(&b.text),
                soft: b.soft,
                button: text(&b.button),
                command: text(command),
                id: text(id),
            }
        })
        .collect();
    if !window.get_banners().iter().eq(banners.iter().cloned()) {
        window.set_banners(model(banners));
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn image(picture: &Picture) -> slint::Image {
    slint::Image::from_rgba8_premultiplied(
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &picture.rgba,
            picture.side,
            picture.side,
        ),
    )
}

fn apply(window: &ui::SettingsWindow, shown: Shown, changed: bool) {
    let Shown {
        view,
        toast,
        picture,
        float,
        mock,
    } = shown;
    if changed {
        apply_view(window, &view);
        let nav = window.global::<ui::Nav>();
        nav.set_changes(nav.get_changes().wrapping_add(1));
    }
    if let Some(wheel) = float {
        FLOAT.with_borrow(|float| {
            if let Some(float) = float {
                float.set_picture(image(&wheel));
                let resting = wheel.caption == crate::preview::TRY_CAPTION;
                float.set_caption(text(if resting { "" } else { &wheel.caption }));
            }
        });
    }
    if let Some(picture) = picture {
        window.set_preview_image(image(&picture));
        window.set_preview_caption(text(&picture.caption));
        window.set_preview_resting(picture.caption == crate::preview::TRY_CAPTION);
    }
    if let Some(theme) = mock {
        let c = |c: haven_ui::theme::Rgba| slint::Color::from_argb_u8(c.a, c.r, c.g, c.b);
        window.set_mock(ui::Mock {
            bg: c(theme.search_bg),
            fg: c(theme.search_fg),
            radius: theme.search_radius,
            width: theme.search_width,
            height: theme.search_height,
            padding: theme.search_padding,
            font_size: theme.search_font_size,
            row_height: theme.row_height,
            selected: c(theme.row_selected_bg),
            placeholder: c(theme.placeholder),
            placeholder_text: text(&theme.placeholder_text),
            outline: c(theme.pinned_outline),
            outline_unfocused: c(theme.pinned_outline_unfocused),
            outline_width: theme.pinned_outline_width,
            pinned_radius: theme.pinned_radius,
            pin: c(theme.pinned_icon),
        });
    }
    if let Some(toast) = toast {
        window.set_toast_undo(offers_undo(&toast));
        window.set_toast(text(&toast));
        window.set_toast_serial(window.get_toast_serial() + 1);
    }
}

fn apply_view(window: &ui::SettingsWindow, view: &View) {
    // Asked before the page is set: another page or menu starts with new rows at
    // the top. A menu that only got a new name is not another menu.
    let was = window.get_menu();
    let renamed = window.get_menus().iter().any(|m| m == was)
        && !view.menus.iter().any(|m| m.as_str() == was.as_str())
        && !window.get_menus().iter().any(|m| m == view.menu.as_str());
    let stays =
        window.get_page() == view.page.name() && (was == view.menu.as_str() || renamed);
    if !stays {
        window.set_fresh(window.get_fresh() + 1);
    }
    window.set_page(text(view.page.name()));
    window.set_heading(text(&view.title));
    window.set_intro(text(&view.intro));
    window.set_searching(view.searching);
    window.set_search_text(text(&view.search));
    window.set_filter_text(text(&view.filter));
    set_items(window, &view.items, stays);
    set_banners(window, view);
    window.set_locked(view.locked);
    window.set_changed_count(i32::try_from(view.changed).unwrap_or(i32::MAX));
    window.set_broken(view.broken);
    window.set_can_undo(view.can_undo);
    window.set_can_redo(view.can_redo);
    window.set_status(text(&view.status));
    // Red is for a mistake in the file; a change that still waits has its own message.
    window.set_status_bad(view.status_bad && view.broken);
    window.set_quiet(text(&view.quiet));
    if window.get_tabs().iter().count() != view.tabs.len() {
        window.set_tabs(model(view.tabs.iter().map(|t| text(t)).collect()));
        window.set_tab_icons(model(view.tabs.iter().map(|t| icons::tab(t).into()).collect()));
    }
    window.set_tab(i32::try_from(view.tab).unwrap_or(0));
    let scopes: Vec<ui::Opt> = view
        .scopes
        .iter()
        .enumerate()
        .map(|(i, name)| ui::Opt {
            id: text(&i.to_string()),
            label: text(name),
            ..ui::Opt::default()
        })
        .collect();
    if !window.get_scopes().iter().eq(scopes.iter().cloned()) {
        window.set_scopes(model(scopes));
    }
    window.set_scope(text(&view.scope.to_string()));
    window.set_preview(text(match view.preview {
        None | Some(PreviewKind::Float) => "",
        // It is in the small window.
        Some(PreviewKind::Try | PreviewKind::Wheel) if view.floating => "",
        Some(PreviewKind::Try) => "try",
        Some(PreviewKind::Wheel) => "wheel",
        Some(PreviewKind::Field) => "field",
        Some(PreviewKind::Pinned) => "pinned",
        Some(PreviewKind::Edit) => "edit",
    }));
    let menus: Vec<SharedString> = view.menus.iter().map(|m| text(m)).collect();
    if !window.get_menus().iter().eq(menus.iter().cloned()) {
        window.set_menus(model(menus));
    }
    window.set_floating(view.floating);
    window.set_menu(text(&view.menu));
    window.set_recording(view.recording);
    let head = view.editor.clone().unwrap_or_default();
    window.set_editor(view.editor.is_some());
    window.set_editor_up(text(&head.up));
    window.set_editor_here(text(&head.here));
    window.set_editor_can_add(head.can_add);
    window.set_editor_centre(head.centre);
    window.set_editor_under(text(&head.under));
    window.set_reset_all(view.reset_all);
    window.set_folder(text(&view.folder));
    let line = |l: &crate::view::Line| ui::Line {
        number: i32::try_from(l.number).unwrap_or(i32::MAX),
        key: text(&l.key),
        middle: text(&l.middle),
        rest: text(&l.rest),
        cls: text(l.class),
        marked: l.marked,
    };
    let lines: Vec<ui::Line> = view.lines.iter().map(line).collect();
    let columns = lines
        .iter()
        .map(|l| l.key.chars().count() + l.middle.chars().count() + l.rest.chars().count())
        .max()
        .unwrap_or(0);
    window.set_columns(i32::try_from(columns).unwrap_or(0));
    if !window.get_lines().iter().eq(lines.iter().cloned()) {
        window.set_lines(model(lines));
    }
    let refs: Vec<ui::Ref> = view
        .refs
        .iter()
        .map(|r| ui::Ref {
            id: text(&r.id),
            code: text(&r.code),
            about: text(&r.about),
            in_file: r.in_file,
            can_add: r.can_add,
            marked: r.marked,
        })
        .collect();
    if !window.get_refs().iter().eq(refs.iter().cloned()) {
        window.set_refs(model(refs));
    }
    window.set_marked_line(i32::try_from(view.marked_line).unwrap_or(0));
    window.set_file_text(text(&view.file_text));
}
