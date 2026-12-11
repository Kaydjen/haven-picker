//! The render thread: owns the overlay surfaces' pixels. It receives overlay commands in order
//! and the newest `View` through a latest-wins mailbox, draws the wheel of every level and the
//! panel with the `haven-ui` renderers, commits dirty rectangles, and ticks at the display rate
//! only while something animates. At rest it sleeps on a condition variable (0 % CPU).

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use haven_api::{
    Clock, Component, DynView, Failure, FieldId, FieldPlace, FieldView, MenuView, OverlayCmd,
    Placement, PlatformEvent, PinnedCmd, PinnedEvent, PinnedMouse, PinnedRegions, Point, Rect,
    RequestId, Surface, TextView, UiEvent, View, ViewMode,
};
use haven_core::Msg;
use haven_ui::panel::{FieldGeom, FieldRenderer, ListSlot, PanelRenderer, field_size_px};
use haven_ui::placement::{PlaceInput, place};
use haven_ui::{DirFontSource, FsIcons, Fonts, Theme, WheelRenderer};

use crate::backend::{Backend, SharedBackend};
use crate::inbox::{Inbound, Inbox, Trace};

/// Wheel windows of the platform (levels 0..=3).
const LEVELS: usize = 4;
/// Derived (DPI-scaled) menus kept for reuse.
const DERIVED_CAP: usize = 16;

pub enum RenderCmd {
    Overlay(OverlayCmd),
    /// Build the caches of these menus at these DPI scales while idle.
    Prewarm { menus: Vec<Arc<MenuView>>, dpis: Vec<f32> },
    Settings { reduce_motion: bool, flash_ms: u32 },
    /// Where plugin and config icons are looked up.
    IconBase(std::path::PathBuf),
    /// The core's request for a pinned field's window.
    Pinned(PinnedCmd),
    /// The mouse did something in a pinned field's window.
    PinnedMouse { id: FieldId, mouse: PinnedMouse },
    /// The mouse did something in the text of the menu field (panel-window pixels).
    FieldMouse(PinnedMouse),
    /// Pinned windows are hidden (exclusive fullscreen in front) or shown again.
    PinnedHidden(bool),
    /// The adapter was built again: its windows are made again.
    PinnedRebuild,
}

/// What the render thread knows about one pinned field's window.
struct PinnedDraw {
    pos: Point,
    dpi: f32,
    size: (u32, u32),
    renderer: Option<FieldRenderer>,
    /// What the buffer shows now (text, focus, pin hover).
    drawn: Option<(TextView, bool, bool)>,
    text: TextView,
    geom: Option<FieldGeom>,
    hover: bool,
    /// Where a text press started (byte offset), while the button is held.
    anchor: Option<usize>,
    blink_at: Option<Instant>,
    focused: bool,
}

#[derive(Default)]
struct Mailbox {
    cmds: Vec<RenderCmd>,
    view: Option<Box<View>>,
    quit: bool,
}

struct Shared {
    m: Mutex<Mailbox>,
    cv: Condvar,
}

/// The owner thread's handle to the render thread.
pub struct RenderHandle {
    shared: Arc<Shared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl RenderHandle {
    pub fn start(
        backend: SharedBackend,
        inbox: Inbox,
        clock: Arc<dyn Clock>,
        trace: Arc<Trace>,
        icon_base: std::path::PathBuf,
    ) -> Self {
        let shared = Arc::new(Shared {
            m: Mutex::new(Mailbox::default()),
            cv: Condvar::new(),
        });
        let s = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("haven-render".into())
            .spawn(move || Render::new(s, backend, inbox, clock, trace, icon_base).run())
            .ok();
        Self {
            shared,
            join: Mutex::new(join),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Mailbox> {
        self.shared.m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send(&self, cmd: RenderCmd) {
        self.lock().cmds.push(cmd);
        self.shared.cv.notify_one();
    }

    /// Replaces the frame request still waiting (latest wins).
    pub fn present(&self, view: View) {
        self.lock().view = Some(Box::new(view));
        self.shared.cv.notify_one();
    }

    pub fn stop(&self) {
        self.lock().quit = true;
        self.shared.cv.notify_one();
        let join = self.join.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(j) = join {
            let _ = j.join();
        }
    }
}

impl Drop for RenderHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Derived {
    src: Arc<MenuView>,
    dpi: f32,
    out: Arc<MenuView>,
}

struct Render {
    shared: Arc<Shared>,
    backend: SharedBackend,
    inbox: Inbox,
    clock: Arc<dyn Clock>,
    trace: Arc<Trace>,
    wheel: Option<WheelRenderer>,
    panel: Option<PanelRenderer>,
    fonts: Option<Arc<Fonts>>,
    view: Option<View>,
    theme: Theme,
    theme_key: Option<(String, u64)>,
    placements: [Option<Placement>; LEVELS],
    shown: [bool; LEVELS],
    last_alpha: [Option<u8>; LEVELS],
    /// Highest level that was drawn (to clear levels the core popped).
    drawn_to: usize,
    panel_size: (u32, u32),
    panel_buttons: Vec<(String, Rect)>,
    panel_only: bool,
    /// Where the panel sits while it is shown alone.
    panel_anchor: Option<Point>,
    /// The panel window shows something (it was committed with content).
    panel_on: bool,
    /// Centre the panel was last put at around a field (physical px).
    field_anchor: Option<Point>,
    /// Top-left corner of the panel in the virtual desktop, physical px.
    panel_origin: Point,
    /// The list side the core was told about last.
    list_above: bool,
    /// The pin button of the last frame, panel pixels.
    pin_rect: Option<Rect>,
    /// The menu field of the last panel frame: its text, where the text is, the DPI scale.
    menu_field: Option<(String, FieldGeom, f32)>,
    /// Where a press in the menu field's text started (byte offset), while the button is held.
    menu_anchor: Option<usize>,
    /// The panel window fades in: when it started and for how long (ms).
    fade: Option<(Instant, f32)>,
    /// When the picture needs a frame again without any request (caret blink, pin hover).
    wake: Option<Instant>,
    pinned: HashMap<u64, PinnedDraw>,
    pinned_hidden: bool,
    /// A pinned window is being dragged (its list stays away), or was and the text is still
    /// what it was then.
    pinned_drag: Option<(FieldId, Option<String>)>,
    derived: Vec<Derived>,
    prewarm: VecDeque<(Arc<MenuView>, f32)>,
    animating: bool,
    reduce_motion: bool,
    flash_ms: u32,
    icon_base: Option<std::path::PathBuf>,
    started: Instant,
    panics: u32,
}

fn fail(inbox: &Inbox, clock: &dyn Clock, kind: &str, detail: String) {
    tracing::warn!(target: "render", "{kind}: {detail}");
    inbox.msg(Msg::Platform(PlatformEvent::Failed(Failure {
        source: Component::Render,
        kind: kind.to_owned(),
        detail,
        at: clock.now(),
        origin: None,
    })));
}

impl Render {
    fn new(
        shared: Arc<Shared>,
        backend: SharedBackend,
        inbox: Inbox,
        clock: Arc<dyn Clock>,
        trace: Arc<Trace>,
        icon_base: std::path::PathBuf,
    ) -> Self {
        Self {
            shared,
            backend,
            inbox,
            clock,
            trace,
            wheel: None,
            panel: None,
            fonts: None,
            view: None,
            theme: Theme::default(),
            theme_key: None,
            placements: std::array::from_fn(|_| None),
            shown: [false; LEVELS],
            last_alpha: [None; LEVELS],
            drawn_to: 0,
            panel_size: (0, 0),
            panel_buttons: Vec::new(),
            panel_only: false,
            panel_anchor: None,
            panel_on: false,
            field_anchor: None,
            panel_origin: Point::new(0.0, 0.0),
            list_above: false,
            pin_rect: None,
            menu_field: None,
            menu_anchor: None,
            fade: None,
            wake: None,
            pinned: HashMap::new(),
            pinned_hidden: false,
            pinned_drag: None,
            derived: Vec::new(),
            prewarm: VecDeque::new(),
            animating: false,
            reduce_motion: false,
            flash_ms: 110,
            icon_base: Some(icon_base),
            started: Instant::now(),
            panics: 0,
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Loads fonts and builds the renderers. Must run on this thread (Slint is thread-bound).
    fn init_renderers(&mut self) {
        let dir = self.backend.get().fonts_dir;
        let fonts = Fonts::load(&DirFontSource::new(dir), "Segoe UI", &["Segoe UI Symbol"]);
        let fonts = match fonts {
            Ok(f) => Arc::new(f),
            Err(e) => {
                fail(&self.inbox, &*self.clock, "fonts", format!("{e}; the menu cannot be drawn"));
                return;
            }
        };
        let icons = || {
            Box::new(FsIcons {
                base: self.icon_base.clone(),
            })
        };
        let mut wheel = WheelRenderer::new(Arc::clone(&fonts), icons());
        wheel.set_reduce_motion(self.reduce_motion);
        wheel.set_flash_ms(self.flash_ms);
        self.wheel = Some(wheel);
        match PanelRenderer::new(Arc::clone(&fonts), icons()) {
            Ok(p) => self.panel = Some(p),
            Err(e) => fail(&self.inbox, &*self.clock, "panel", e.to_string()),
        }
        self.fonts = Some(fonts);
    }

    fn run(mut self) {
        self.init_renderers();
        loop {
            let mut timer = false;
            let (cmds, view, quit) = {
                let mut g = self.shared.m.lock().unwrap_or_else(PoisonError::into_inner);
                while !g.quit
                    && g.cmds.is_empty()
                    && g.view.is_none()
                    && !self.animating
                    && self.prewarm.is_empty()
                {
                    let Some(at) = self.wake else {
                        g = self.shared.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
                        continue;
                    };
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        timer = true;
                        break;
                    }
                    g = self
                        .shared
                        .cv
                        .wait_timeout(g, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                (std::mem::take(&mut g.cmds), g.view.take(), g.quit)
            };
            if quit {
                return;
            }
            let outcome = catch_unwind(AssertUnwindSafe(|| self.step(cmds, view, timer)));
            if outcome.is_err() {
                self.recover();
            }
        }
    }

    /// A panic in a frame: forget what was drawn and carry on (the one restart); a second one
    /// is reported as a dead thread.
    fn recover(&mut self) {
        self.panics += 1;
        tracing::error!(target: "render", "the render thread panicked ({} time)", self.panics);
        self.view = None;
        self.animating = false;
        self.placements = std::array::from_fn(|_| None);
        self.shown = [false; LEVELS];
        let b = self.backend.get();
        let _ = catch_unwind(AssertUnwindSafe(|| b.overlay.hide()));
        if self.panics > 1 {
            self.inbox.msg(Msg::Platform(PlatformEvent::ThreadDied {
                name: "haven-render".to_owned(),
                at: self.clock.now(),
            }));
        }
    }

    fn step(&mut self, cmds: Vec<RenderCmd>, view: Option<Box<View>>, timer: bool) {
        let b = self.backend.get();
        let builds_before = self.wheel.as_ref().map_or(0, |w| w.cache_stats().builds);
        let mut touched = view.is_some() || timer;
        for c in cmds {
            touched = true;
            self.command(&b, c);
        }
        if let Some(v) = view {
            self.set_view(*v);
        }
        if touched || self.animating {
            let mut committed = self.frame(&b);
            committed |= self.settle_trail(&b);
            if committed || self.animating {
                pace(&b);
            }
        } else if let Some((menu, dpi)) = self.prewarm.pop_front() {
            self.warm(&menu, dpi);
        }
        let built = self.wheel.as_ref().is_some_and(|w| w.cache_stats().builds > builds_before);
        if built {
            self.release_fonts();
        }
    }

    fn command(&mut self, b: &Backend, c: RenderCmd) {
        match c {
            RenderCmd::Overlay(OverlayCmd::Show(p) | OverlayCmd::Place(p)) => {
                let level = usize::from(p.level);
                if level < LEVELS {
                    self.placements[level] = Some(p);
                }
            }
            RenderCmd::Overlay(OverlayCmd::Hide) => {
                b.overlay.hide();
                self.after_hide(b);
            }
            RenderCmd::Prewarm { menus, dpis } => {
                self.prewarm.clear();
                for m in menus {
                    for d in &dpis {
                        self.prewarm.push_back((m.clone(), *d));
                    }
                }
            }
            RenderCmd::Settings { reduce_motion, flash_ms } => {
                self.reduce_motion = reduce_motion;
                self.flash_ms = flash_ms;
                if let Some(w) = &mut self.wheel {
                    w.set_reduce_motion(reduce_motion);
                    w.set_flash_ms(flash_ms);
                }
            }
            RenderCmd::Pinned(cmd) => self.pinned_cmd(b, cmd),
            RenderCmd::PinnedMouse { id, mouse } => self.pinned_mouse(id, mouse),
            RenderCmd::FieldMouse(mouse) => self.field_mouse(mouse),
            RenderCmd::PinnedHidden(hide) => {
                if hide != self.pinned_hidden {
                    self.pinned_hidden = hide;
                    if hide {
                        b.pinned.hide_all();
                    } else {
                        b.pinned.show_all();
                        for d in self.pinned.values_mut() {
                            d.drawn = None;
                        }
                    }
                }
            }
            RenderCmd::PinnedRebuild => {
                for (id, d) in &mut self.pinned {
                    log(
                        b.pinned.create(FieldId(*id), d.pos, d.size.0, d.size.1),
                        "recreate pinned",
                    );
                    d.drawn = None;
                }
                if self.pinned_hidden {
                    b.pinned.hide_all();
                }
            }
            RenderCmd::IconBase(dir) => {
                if self.icon_base.as_ref() != Some(&dir) {
                    self.icon_base = Some(dir);
                    // The renderers took their icon source at creation: build them again.
                    self.init_renderers();
                    for d in self.pinned.values_mut() {
                        d.renderer = None;
                        d.drawn = None;
                    }
                    self.after_hide(b);
                }
            }
        }
    }

    fn set_view(&mut self, v: View) {
        if let Some(m) = &v.menu {
            let key = (m.id.to_string(), m.theme_rev);
            if self.theme_key.as_ref() != Some(&key) {
                self.theme = Theme::resolve(&m.theme);
                self.theme_key = Some(key);
            }
        }
        self.view = Some(v);
    }

    /// Windows are hidden: forget what they showed, and feed the renderers a closed frame so the
    /// next open plays its open animation again.
    fn after_hide(&mut self, b: &Backend) {
        self.placements = std::array::from_fn(|_| None);
        self.shown = [false; LEVELS];
        self.last_alpha = [None; LEVELS];
        self.drawn_to = 0;
        self.panel_size = (0, 0);
        self.panel_buttons.clear();
        self.panel_only = false;
        self.panel_on = false;
        self.field_anchor = None;
        self.pin_rect = None;
        self.menu_field = None;
        self.menu_anchor = None;
        self.fade = None;
        self.wake = None;
        self.set_list_side(false);
        self.animating = false;
        let closed = View::closed();
        let now = self.now_ms();
        if let Some(w) = &mut self.wheel {
            for level in 0..LEVELS {
                let lv = u8::try_from(level).unwrap_or(0);
                let _ = b.overlay.with_buffer(Surface::Wheel(lv), &mut |mut buf| {
                    w.frame_level(&closed, level, now, &mut buf);
                });
            }
        }
        if let Some(p) = &mut self.panel {
            let theme = &self.theme;
            let _ = b.overlay.with_buffer(Surface::Panel, &mut |mut buf| {
                p.render(&DynView::default(), theme, 1.0, &mut buf);
            });
        }
    }

    // ---- scaling ----

    /// The menu with the monitor's DPI folded into its scale (the core's views carry the user
    /// scale only; the renderer's scale is physical pixels per logical pixel).
    fn derive(&mut self, src: &Arc<MenuView>, dpi: f32) -> Arc<MenuView> {
        if (dpi - 1.0).abs() < 1e-3 {
            return Arc::clone(src);
        }
        if let Some(d) = self
            .derived
            .iter()
            .find(|d| Arc::ptr_eq(&d.src, src) && (d.dpi - dpi).abs() < 1e-3)
        {
            return Arc::clone(&d.out);
        }
        let mut m = (**src).clone();
        m.scale *= dpi;
        let out = Arc::new(m);
        if self.derived.len() >= DERIVED_CAP {
            self.derived.remove(0);
        }
        self.derived.push(Derived {
            src: Arc::clone(src),
            dpi,
            out: Arc::clone(&out),
        });
        out
    }

    fn scaled(&mut self, v: &View, dpi: f32) -> View {
        let mut out = v.clone();
        out.menu = v.menu.as_ref().map(|m| self.derive(m, dpi));
        for (t, src) in out.dynamic.trail.iter_mut().zip(&v.dynamic.trail) {
            t.menu = self.derive(&src.menu, dpi);
        }
        // The renderer multiplies the dot's offset by the wheel scale; the core's pointer is in
        // physical pixels already, so it is divided here.
        if let Some(m) = &out.menu {
            let k = m.scale.max(0.01);
            let c = out.dynamic.centre;
            let d = out.dynamic.dot;
            out.dynamic.dot = Point::new(c.x + (d.x - c.x) / k, c.y + (d.y - c.y) / k);
        }
        out
    }

    /// Layers are built; the bold face and the fallbacks are parsed again when the next build
    /// needs them.
    fn release_fonts(&self) {
        if self.prewarm.is_empty()
            && let Some(f) = &self.fonts
            && f.has_idle_to_release()
        {
            f.release_idle();
        }
    }

    /// Builds the trail looks the last frame asked for and draws again with them.
    fn settle_trail(&mut self, b: &Backend) -> bool {
        let Some(w) = &mut self.wheel else {
            return false;
        };
        let pending = w.take_pending_trail();
        if pending.is_empty() {
            return false;
        }
        for m in &pending {
            w.prepare(m);
        }
        self.frame(b)
    }

    fn warm(&mut self, menu: &Arc<MenuView>, dpi: f32) {
        let m = self.derive(menu, dpi);
        if let Some(w) = &mut self.wheel {
            w.prewarm(&m);
            let st = w.cache_stats();
            tracing::debug!(target: "render", "prewarm: {} layer sets, {} bytes", st.entries, st.bytes);
        }
    }

    // ---- frames ----

    /// Draws and commits what changed. Returns whether anything was committed.
    fn frame(&mut self, b: &Backend) -> bool {
        let Some(view) = self.view.take() else {
            self.animating = false;
            return false;
        };
        self.wake = None;
        let closed = view.dynamic.mode == ViewMode::Closed || view.menu.is_none();
        let list_view = if closed { self.pinned_list_view(b, &view.dynamic) } else { None };
        let list_only = list_view.as_ref().is_some_and(|v| v.field.is_some());
        if let Some(p) = &mut self.panel {
            p.set_list_only(list_only);
        }
        let mut committed = if closed {
            self.animating = false;
            self.frame_closed(b, list_view.as_ref().unwrap_or(&view.dynamic))
        } else {
            self.frame_open(b, &view)
        };
        committed |= self.frame_pinned(b, &view.dynamic);
        self.view = Some(view);
        committed
    }

    // ---- pinned fields ----

    /// The view with the result list of the focused pinned field turned into a list under that
    /// window (the field itself is its own window, so only the list is drawn). `None` = the
    /// view is used as it is.
    fn pinned_list_view(&mut self, b: &Backend, dynv: &DynView) -> Option<DynView> {
        let id = dynv.search.as_ref()?.pinned?;
        let mut out = dynv.clone();
        let shown = dynv.field.is_none() && dynv.card.is_none() && dynv.toast.is_none();
        let pv = dynv.pinned.iter().find(|p| p.id == id);
        let text_empty = pv.is_none_or(|p| p.text.text.is_empty());
        let held = match &self.pinned_drag {
            Some((d, None)) if *d == id => true,
            Some((d, Some(t))) if *d == id => pv.is_some_and(|p| &p.text.text == t),
            _ => false,
        };
        if !held && matches!(&self.pinned_drag, Some((d, Some(_))) if *d == id) {
            // The text changed since the drag: the list may come back.
            self.pinned_drag = None;
        }
        let (Some(pv), true) = (pv, shown && !text_empty && !held && !self.pinned_hidden) else {
            out.search = None;
            return Some(out);
        };
        if !pv.focused {
            out.search = None;
            return Some(out);
        }
        let dpi = Self::pinned_dpi(b, pv.pos);
        let (w, h) = field_size_px(&self.theme, dpi);
        let centre = Point::new(pv.pos.x + w as f32 / 2.0, pv.pos.y + h as f32 / 2.0);
        out.centre = centre;
        out.monitor = b.displays.at_point(centre).or(out.monitor);
        out.field = Some(FieldView {
            text: pv.text.clone(),
            active: true,
            place: FieldPlace::OverWheel,
            can_pin: false,
        });
        Some(out)
    }

    fn pinned_dpi(b: &Backend, pos: Point) -> f32 {
        b.displays.at_point(pos).map_or(1.0, |m| m.dpi_scale.0.max(0.1))
    }

    fn pinned_cmd(&mut self, b: &Backend, cmd: PinnedCmd) {
        match cmd {
            PinnedCmd::Create { id, pos, .. } => {
                let dpi = Self::pinned_dpi(b, pos);
                let size = field_size_px(&self.theme, dpi);
                log(b.pinned.create(id, pos, size.0, size.1), "create pinned");
                if self.pinned_hidden {
                    b.pinned.hide_all();
                }
                self.pinned.insert(
                    id.0,
                    PinnedDraw {
                        pos,
                        dpi,
                        size,
                        renderer: None,
                        drawn: None,
                        text: TextView::default(),
                        geom: None,
                        hover: false,
                        anchor: None,
                        blink_at: None,
                        focused: false,
                    },
                );
            }
            PinnedCmd::Move { id, pos } => {
                b.pinned.move_to(id, pos);
                if let Some(d) = self.pinned.get_mut(&id.0) {
                    d.pos = pos;
                }
            }
            PinnedCmd::Destroy { id } => {
                b.pinned.destroy(id);
                self.pinned.remove(&id.0);
                if self.pinned_drag.as_ref().is_some_and(|(d, _)| *d == id) {
                    self.pinned_drag = None;
                }
            }
            PinnedCmd::Focus { id } => b.pinned.focus(id),
            PinnedCmd::ReturnFocus => b.pinned.return_focus(),
        }
    }

    fn pinned_post(&self, id: FieldId, event: PinnedEvent) {
        self.inbox.msg(Msg::Platform(PlatformEvent::Pinned {
            id,
            event,
            at: self.clock.now(),
        }));
    }

    /// Caret offset under window-local `x` of a pinned field.
    fn pinned_hit(&self, id: FieldId, x: i32) -> Option<usize> {
        let d = self.pinned.get(&id.0)?;
        let (geom, r) = (d.geom?, d.renderer.as_ref()?);
        let bx = (x as f32 - geom.view.x) + geom.scroll;
        Some(r.hit_offset(&d.text.text, bx.max(0.0), &self.theme, d.dpi))
    }

    /// Caret offset under panel-window `x` in the menu field's text.
    fn menu_hit(&self, x: i32) -> Option<usize> {
        let (text, geom, dpi) = self.menu_field.as_ref()?;
        let bx = (x as f32 - geom.view.x) + geom.scroll;
        Some(self.panel.as_ref()?.hit_offset(text, bx.max(0.0), &self.theme, *dpi))
    }

    fn field_select(&self, anchor: usize, caret: usize) {
        self.inbox.msg(Msg::Platform(PlatformEvent::Ui {
            event: UiEvent::FieldSelect { anchor, caret },
            at: self.clock.now(),
        }));
    }

    fn field_mouse(&mut self, mouse: PinnedMouse) {
        match mouse {
            PinnedMouse::TextDown { x, .. } => {
                if let Some(off) = self.menu_hit(x) {
                    self.menu_anchor = Some(off);
                    self.field_select(off, off);
                }
            }
            PinnedMouse::TextDrag { x, .. } => {
                if let (Some(anchor), Some(caret)) = (self.menu_anchor, self.menu_hit(x)) {
                    self.field_select(anchor, caret);
                }
            }
            PinnedMouse::PinHover(_) | PinnedMouse::EndClick | PinnedMouse::Drag(_) => {}
        }
    }

    fn pinned_mouse(&mut self, id: FieldId, mouse: PinnedMouse) {
        match mouse {
            PinnedMouse::PinHover(h) => {
                if let Some(d) = self.pinned.get_mut(&id.0) {
                    d.hover = h;
                }
            }
            PinnedMouse::TextDown { x, .. } => {
                if let Some(off) = self.pinned_hit(id, x) {
                    if let Some(d) = self.pinned.get_mut(&id.0) {
                        d.anchor = Some(off);
                    }
                    self.pinned_post(id, PinnedEvent::Select { anchor: off, caret: off });
                }
            }
            PinnedMouse::TextDrag { x, .. } => {
                let anchor = self.pinned.get(&id.0).and_then(|d| d.anchor);
                if let (Some(anchor), Some(caret)) = (anchor, self.pinned_hit(id, x)) {
                    self.pinned_post(id, PinnedEvent::Select { anchor, caret });
                }
            }
            PinnedMouse::EndClick => {
                if let Some(len) = self.pinned.get(&id.0).map(|d| d.text.text.len()) {
                    self.pinned_post(id, PinnedEvent::Select { anchor: len, caret: len });
                }
            }
            PinnedMouse::Drag(on) => {
                self.pinned_drag = if on {
                    Some((id, None))
                } else {
                    let text = self.pinned.get(&id.0).map(|d| d.text.text.clone());
                    text.map(|t| (id, Some(t)))
                };
            }
        }
    }

    /// Draws the windows of pinned fields whose picture changed. Returns whether any was
    /// committed; the caret blink is merged into the next wake-up.
    fn frame_pinned(&mut self, b: &Backend, dynv: &DynView) -> bool {
        if self.pinned.is_empty() || self.pinned_hidden {
            return false;
        }
        let Some(fonts) = self.fonts.clone() else {
            return false;
        };
        let theme = self.theme.clone();
        let now = Instant::now();
        let mut committed = false;
        let mut next: Option<Instant> = None;
        for pv in &dynv.pinned {
            let dpi = Self::pinned_dpi(b, pv.pos);
            let base = self.icon_base.clone();
            let Some(d) = self.pinned.get_mut(&pv.id.0) else {
                continue;
            };
            d.text = pv.text.clone();
            d.focused = pv.focused;
            if (d.dpi - dpi).abs() > 1e-3 {
                d.dpi = dpi;
                d.size = field_size_px(&theme, dpi);
                log(b.pinned.resize(pv.id, d.size.0, d.size.1), "resize pinned");
                d.drawn = None;
            }
            let state = (pv.text.clone(), pv.focused, d.hover);
            let due = d.blink_at.is_some_and(|t| t <= now);
            if d.drawn.as_ref() == Some(&state) && !due {
                next = min_instant(next, d.blink_at);
                continue;
            }
            if d.renderer.is_none() {
                let icons = Box::new(FsIcons { base });
                match FieldRenderer::new(Arc::clone(&fonts), icons) {
                    Ok(r) => d.renderer = Some(r),
                    Err(e) => {
                        fail(&self.inbox, &*self.clock, "field", e.to_string());
                        continue;
                    }
                }
            }
            let Some(r) = d.renderer.as_mut() else { continue };
            let mut out = None;
            let (focused, hover, scale) = (pv.focused, d.hover, d.dpi);
            log(
                b.pinned.with_buffer(pv.id, &mut |mut buf| {
                    out = Some(r.render_field(&pv.text, focused, hover, &theme, scale, &mut buf));
                }),
                "pinned buffer",
            );
            let Some(frame) = out else { continue };
            d.geom = frame.text;
            d.drawn = Some(state);
            d.blink_at = frame.redraw_in.map(|t| now + t);
            next = min_instant(next, d.blink_at);
            b.pinned.set_regions(
                pv.id,
                PinnedRegions {
                    pin: frame.pin,
                    text: frame.text.map(|g| g.view),
                },
            );
            if let Some(dirty) = frame.dirty {
                log(b.pinned.commit(pv.id, Some(dirty)), "commit pinned");
                committed = true;
            }
        }
        if let Some(t) = next {
            self.wake = min_instant(self.wake, Some(t));
        }
        committed
    }

    /// Nothing open: only a card or a toast may be on screen.
    fn frame_closed(&mut self, b: &Backend, dynv: &DynView) -> bool {
        let field = dynv.field.is_some() || dynv.search.is_some();
        if dynv.card.is_none() && dynv.toast.is_none() && !field {
            if self.panel_only {
                b.overlay.hide();
                self.after_hide(b);
            }
            return false;
        }
        let dpi = dynv.monitor.as_ref().map_or(1.0, |m| m.dpi_scale.0.max(0.1));
        let work = dynv
            .monitor
            .as_ref()
            .map_or(Rect::new(0.0, 0.0, 1920.0, 1040.0), |m| m.work_area);
        let theme = self.theme.clone();
        let origin = self.place_field(dynv, dpi, 0.0, work);
        self.track_pointer(b);
        let Some(panel) = &mut self.panel else {
            return false;
        };
        let (w, h) = panel.layout(dynv, &theme).size_px(dpi);
        if (w, h) != self.panel_size {
            log(b.overlay.resize(Surface::Panel, w, h), "resize panel");
            self.panel_size = (w, h);
        }
        let anchor = match origin {
            Some(o) => Point::new(o.x + w as f32 / 2.0, o.y + h as f32 / 2.0),
            None => dynv
                .anchor
                .unwrap_or_else(|| Point::new(work.x + work.w / 2.0, work.y + work.h * 0.62)),
        };
        self.panel_origin = Point::new(anchor.x - w as f32 / 2.0, anchor.y - h as f32 / 2.0);
        if !self.panel_only || self.panel_anchor != Some(anchor) {
            log(b.overlay.show_panel(work, anchor), "show panel");
            self.panel_only = true;
            self.panel_anchor = Some(anchor);
        }
        let mut out = None;
        log(
            b.overlay.with_buffer(Surface::Panel, &mut |mut buf| {
                out = Some(panel.render(dynv, &theme, dpi, &mut buf));
            }),
            "panel buffer",
        );
        let Some(frame) = out else { return false };
        let card = dynv.card.as_ref().map_or_else(
            || RequestId(dynv.toast.as_ref().map_or(0, |t| t.id)),
            |c| c.card,
        );
        self.after_render(&frame);
        self.sync_card_regions(b, card, frame.buttons);
        if frame.dirty.is_some() {
            log(b.overlay.commit(Surface::Panel, None, 255), "commit panel");
            self.panel_on = true;
            return true;
        }
        false
    }

    /// Decides where the field goes and which side its list takes; returns the top-left corner
    /// of the panel (physical px), or `None` when no field is shown.
    fn place_field(&mut self, dynv: &DynView, dpi: f32, extent: f32, work: Rect) -> Option<Point> {
        let theme = &self.theme;
        let panel = self.panel.as_mut()?;
        if dynv.field.is_none() && dynv.search.is_none() {
            panel.set_slot(None);
            self.set_list_side(false);
            return None;
        }
        let at = dynv.field.as_ref().map_or(FieldPlace::TopThird, |f| f.place);
        let wanted = dynv.search.as_ref().map_or(0, |s| {
            let cap = if s.max_rows == 0 { theme.max_rows } else { s.max_rows };
            s.rows.len().min(cap)
        });
        let placed = place(&PlaceInput {
            place: at,
            centre: dynv.centre,
            wheel_extent: extent,
            work,
            field: (theme.search_width * dpi, theme.search_height * dpi),
            rows_wanted: wanted,
            row_h: theme.row_height * dpi,
            list_pad: haven_ui::panel::LIST_PAD * dpi,
            gap_below: haven_ui::panel::LIST_GAP_BELOW * dpi,
            gap_above: haven_ui::panel::LIST_GAP_ABOVE * dpi,
            wheel_gap: 12.0 * dpi,
        });
        panel.set_slot(Some(ListSlot { above: placed.above, rows: placed.rows }));
        let field_y = panel.layout(dynv, theme).field_y.unwrap_or(0.0) * dpi;
        self.set_list_side(placed.above && wanted > 0);
        Some(Point::new(placed.field.x, placed.field.y - field_y))
    }

    /// Tells the core when the list moved to the other side of the field.
    fn set_list_side(&mut self, above: bool) {
        if self.list_above != above {
            self.list_above = above;
            self.inbox.msg(Msg::Platform(PlatformEvent::Ui {
                event: UiEvent::ListSide { above },
                at: self.clock.now(),
            }));
        }
    }

    /// Pin button hover from the pointer position (the panel is click-through while no region
    /// is armed, so the platform does not report it).
    fn track_pointer(&mut self, b: &Backend) {
        let (Some(panel), Some(pin)) = (&mut self.panel, self.pin_rect) else {
            return;
        };
        let at = b.pointer.cursor_position();
        let o = self.panel_origin;
        let inside = at.is_some_and(|p| {
            Rect::new(o.x + pin.x, o.y + pin.y, pin.w, pin.h).contains(p)
        });
        panel.set_pin_hover(inside);
    }

    /// Remembers what the next timed frame depends on.
    fn note_menu_field(&mut self, frame: &haven_ui::panel::PanelFrame, dynv: &DynView, dpi: f32) {
        self.menu_field = match (&frame.field, &dynv.field) {
            (Some(geom), Some(field)) => Some((field.text.text.clone(), *geom, dpi)),
            _ => None,
        };
    }

    fn after_render(&mut self, frame: &haven_ui::panel::PanelFrame) {
        self.pin_rect = frame.pin;
        let poll = frame.pin.map(|_| Duration::from_millis(80));
        let wait = match (frame.redraw_in, poll) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.wake = wait.map(|d| Instant::now() + d);
    }

    fn sync_card_regions(&mut self, b: &Backend, card: RequestId, buttons: Vec<(String, Rect)>) {
        if buttons != self.panel_buttons {
            b.overlay.set_card_regions(card, &buttons);
            self.panel_buttons = buttons;
        }
    }

    fn frame_open(&mut self, b: &Backend, view: &View) -> bool {
        let dynv = &view.dynamic;
        let dpi = dynv.monitor.as_ref().map_or(1.0, |m| m.dpi_scale.0.max(0.1));
        let sv = self.scaled(view, dpi);
        let now = self.now_ms();
        let active = sv.dynamic.trail.len().min(LEVELS - 1);
        self.panel_only = false;
        let mut committed = false;
        let mut animating = false;
        let top = active.max(self.drawn_to).min(LEVELS - 1);
        for level in 0..=top {
            let lv = u8::try_from(level).unwrap_or(0);
            let menu = if level == active {
                sv.menu.clone()
            } else {
                sv.dynamic.trail.get(level).map(|t| t.menu.clone())
            };
            if let (Some(p), Some(m)) = (self.placements[level].take(), &menu) {
                let side = u32::try_from(WheelRenderer::extent(m) * 2).unwrap_or(16);
                log(b.overlay.resize(Surface::Wheel(lv), side, side), "resize wheel");
                log(b.overlay.show(&p), "show wheel");
                self.shown[level] = true;
                self.last_alpha[level] = None;
                if level == 0 {
                    // Showing the first wheel resets where the platform put the panel.
                    self.field_anchor = None;
                }
            }
            if !self.shown[level] {
                continue;
            }
            let Some(wheel) = &mut self.wheel else {
                continue;
            };
            let builds = wheel.cache_stats().builds;
            let mut out = None;
            log(
                b.overlay.with_buffer(Surface::Wheel(lv), &mut |mut buf| {
                    out = Some(wheel.frame_level(&sv, level, now, &mut buf));
                }),
                "wheel buffer",
            );
            let Some(o) = out else { continue };
            if wheel.cache_stats().builds > builds && level == active {
                tracing::warn!(target: "render", "hot_path_miss: layers built on the open path");
            }
            animating |= !o.done_animating;
            let first = self.last_alpha[level].is_none();
            if o.dirty.is_some() || self.last_alpha[level] != Some(o.alpha) {
                let r = b.overlay.commit(Surface::Wheel(lv), o.dirty, o.alpha);
                log(r, "commit wheel");
                self.last_alpha[level] = Some(o.alpha);
                committed = true;
                if first && level == 0 {
                    if let Some(us) = self.trace.finish() {
                        tracing::info!(target: "latency", "hotkey_to_first_frame_us={us}");
                    }
                    self.inbox.post(Inbound::FirstFrame);
                }
            }
        }
        self.drawn_to = active;
        committed |= self.frame_panel(b, &sv, dpi);
        self.animating = animating || self.fade.is_some();
        committed
    }

    fn frame_panel(&mut self, b: &Backend, sv: &View, dpi: f32) -> bool {
        let dynv = &sv.dynamic;
        let work = dynv
            .monitor
            .as_ref()
            .map_or(Rect::new(0.0, 0.0, 1920.0, 1040.0), |m| m.work_area);
        let extent = sv.menu.as_ref().map_or(0.0, |m| WheelRenderer::drawn_radius(m));
        let origin = self.place_field(dynv, dpi, extent, work);
        self.track_pointer(b);
        let Some(panel) = &mut self.panel else {
            return false;
        };
        let lay = panel.layout(dynv, &self.theme);
        let empty = lay.is_empty();
        let (w, h) = lay.size_px(dpi);
        // A new size or place reaches the screen only with the next commit (one step, no jump).
        let mut moved = false;
        if !empty && (w, h) != self.panel_size {
            log(b.overlay.resize(Surface::Panel, w, h), "resize panel");
            self.panel_size = (w, h);
            moved = true;
        }
        if let (Some(o), false) = (origin, empty) {
            let anchor = Point::new(o.x + w as f32 / 2.0, o.y + h as f32 / 2.0);
            self.panel_origin = o;
            if self.field_anchor != Some(anchor) {
                log(b.overlay.show_panel(work, anchor), "show panel");
                self.field_anchor = Some(anchor);
                moved = true;
            }
        }
        let mut out = None;
        let theme = &self.theme;
        log(
            b.overlay.with_buffer(Surface::Panel, &mut |mut buf| {
                out = Some(panel.render(dynv, theme, dpi, &mut buf));
            }),
            "panel buffer",
        );
        let Some(frame) = out else { return false };
        self.note_menu_field(&frame, dynv, dpi);
        self.after_render(&frame);
        let card = dynv.card.as_ref().map_or(RequestId(0), |c| c.card);
        self.sync_card_regions(b, card, frame.buttons);
        if empty {
            // Nothing to show: the window goes away, the wheel stays.
            if self.panel_on {
                b.overlay.hide_panel();
                self.panel_on = false;
            }
            self.fade = None;
            return false;
        }
        if !self.panel_on {
            self.fade = self.fade_in(dynv);
        }
        if frame.dirty.is_some() || self.fade.is_some() || moved {
            let alpha = self.fade_alpha();
            log(b.overlay.commit(Surface::Panel, None, alpha), "commit panel");
            self.panel_on = true;
            return true;
        }
        false
    }

    /// The panel window appears with a field: it fades in over `field_in_ms` (none with 0 or
    /// when the panel carries only a message, a card or a list). The list appearing later is
    /// not faded: the window is one, and fading it again would dim the field under it.
    fn fade_in(&self, dynv: &DynView) -> Option<(Instant, f32)> {
        let m = &self.theme;
        let scale = if self.reduce_motion { m.reduce_motion_scale } else { 1.0 };
        let ms = m.field_in_ms * scale;
        (dynv.field.is_some() && ms >= 1.0).then(|| (Instant::now(), ms))
    }

    /// Window alpha of this frame; ends the fade when its time is up.
    fn fade_alpha(&mut self) -> u8 {
        let Some((t0, ms)) = self.fade else { return 255 };
        let k = t0.elapsed().as_secs_f32() * 1000.0 / ms;
        if k >= 1.0 {
            self.fade = None;
            return 255;
        }
        (k * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

fn min_instant(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

/// Waits for the next display frame; a compositor that returns at once does not make us spin.
fn pace(b: &Backend) {
    let t = Instant::now();
    (b.vsync)();
    if t.elapsed() < Duration::from_millis(2) {
        thread::sleep(Duration::from_millis(4));
    }
}

fn log(r: haven_api::PlatformResult<()>, what: &str) {
    if let Err(e) = r {
        // `not_shown` and `no_buffer` are normal around hides and closes.
        tracing::debug!(target: "render", "{what}: {e}");
    }
}
