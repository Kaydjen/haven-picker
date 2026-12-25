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
use haven_ui::placement::{PlaceInput, place, place_at};
use haven_ui::{FsIcons, Fonts, Theme, WheelRenderer};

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
    /// The unpinned panel window was dragged to this top-left position (physical screen pixels).
    PanelMoved(Point),
    /// Pinned windows are hidden (exclusive fullscreen in front) or shown again.
    PinnedHidden(bool),
    /// The adapter was built again: its windows are made again.
    PinnedRebuild,
}

/// Active mouse drag anchor inside a text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragAnchor {
    /// Single-click or Shift+click: fixed byte offset.
    Char(usize),
    /// Double-click: fixed word bounds `(lo, hi)`.
    Word(usize, usize),
    /// Triple-click: whole text stays selected while dragging.
    All,
}

/// Key of what the unpinned panel buffer currently shows (for skipping idle repaints).
#[derive(PartialEq)]
struct PanelDrawn {
    dynv: DynView,
    theme: Theme,
    dpi_bits: u32,
    size: (u32, u32),
    pin_hover: bool,
    list_only: bool,
    slot: Option<ListSlot>,
    /// Dots of the loading rows on screen.
    dots: Vec<usize>,
}

/// Target text-space x coordinate for a mouse drag, auto-scrolling smoothly when outside `view`.
fn drag_x(x: i32, geom: FieldGeom, dpi: f32) -> f32 {
    let xf = x as f32;
    if xf < geom.view.x {
        let step = (geom.view.x - xf).clamp(8.0 * dpi, 24.0 * dpi);
        (geom.scroll - step).max(0.0)
    } else if xf > geom.view.right() {
        let step = (xf - geom.view.right()).clamp(8.0 * dpi, 24.0 * dpi);
        geom.scroll + geom.view.w + step
    } else {
        (xf - geom.view.x) + geom.scroll
    }
}

/// Computes `(drag_anchor, anchor, caret)` on `TextDown`.
fn select_on_down(tv: &TextView, off: usize, clicks: u8, shift: bool) -> (DragAnchor, usize, usize) {
    if clicks >= 3 {
        (DragAnchor::All, 0, tv.text.len())
    } else if clicks == 2 {
        let (lo, hi) = haven_core::text::word_bounds(&tv.text, off);
        (DragAnchor::Word(lo, hi), lo, hi)
    } else if shift {
        let anchor = tv.anchor.min(tv.text.len());
        (DragAnchor::Char(anchor), anchor, off)
    } else {
        (DragAnchor::Char(off), off, off)
    }
}

/// Computes `(anchor, caret)` on `TextDrag`.
fn select_on_drag(text: &str, anchor: DragAnchor, off: usize) -> (usize, usize) {
    match anchor {
        DragAnchor::Char(a) => (a, off),
        DragAnchor::Word(lo, hi) => {
            let (wlo, whi) = haven_core::text::word_bounds(text, off);
            if off < lo {
                (hi, wlo)
            } else if off > hi {
                (lo, whi)
            } else {
                (lo, hi)
            }
        }
        DragAnchor::All => (0, text.len()),
    }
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
    /// Where a text press started, while the button is held.
    anchor: Option<DragAnchor>,
    blink_at: Option<Instant>,
    focused: bool,
}

#[derive(Default)]
struct Mailbox {
    cmds: Vec<RenderCmd>,
    /// Places of wheels whose view has not come yet: with the view before it, the window would
    /// get the size of the wheel that goes away.
    places: Vec<RenderCmd>,
    view: Option<Box<View>>,
    /// A picture finished loading: the frame is drawn again.
    redraw: bool,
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
        {
            let mut m = self.lock();
            match cmd {
                RenderCmd::Overlay(OverlayCmd::Show(_) | OverlayCmd::Place(_)) => {
                    m.places.push(cmd);
                    return;
                }
                RenderCmd::Overlay(OverlayCmd::Hide) => {
                    m.places.clear();
                    if let Some(v) = &mut m.view {
                        close_view(v);
                    }
                }
                _ => {}
            }
            m.cmds.push(cmd);
        }
        self.shared.cv.notify_one();
    }

    /// Replaces the frame request still waiting (latest wins).
    pub fn present(&self, view: View) {
        {
            let mut m = self.lock();
            let places = std::mem::take(&mut m.places);
            m.cmds.extend(places);
            m.view = Some(Box::new(view));
        }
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
    /// Dragged top-left of the unpinned menu field (physical screen px); persists across list resizes.
    panel_dragged_field: Option<Point>,
    /// Vertical offset of the field inside the panel window on the last layout (physical px).
    last_field_y_px: f32,
    /// Last field top-left reported to core via `UiEvent::FieldPos` (deduped).
    reported_field_pos: Option<Point>,
    /// The list side the core was told about last.
    list_above: bool,
    /// The pin button of the last frame, panel pixels.
    pin_rect: Option<Rect>,
    /// The menu field of the last panel frame: its text view, where the text is, the DPI scale.
    menu_field: Option<(TextView, FieldGeom, f32)>,
    /// Where a press in the menu field's text started, while the button is held.
    menu_anchor: Option<DragAnchor>,
    /// What the unpinned panel buffer shows now (skips idle repaints).
    panel_drawn: Option<PanelDrawn>,
    /// Next caret blink time for the unpinned panel.
    panel_blink_at: Option<Instant>,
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
            panel_dragged_field: None,
            last_field_y_px: 0.0,
            reported_field_pos: None,
            list_above: false,
            pin_rect: None,
            menu_field: None,
            menu_anchor: None,
            panel_drawn: None,
            panel_blink_at: None,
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
        let fonts = Fonts::load_system(&dir);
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
        let shared = Arc::downgrade(&self.shared);
        wheel.set_cover_waker(Arc::new(move || {
            if let Some(s) = shared.upgrade() {
                s.m.lock().unwrap_or_else(PoisonError::into_inner).redraw = true;
                s.cv.notify_one();
            }
        }));
        self.wheel = Some(wheel);
        match PanelRenderer::new(Arc::clone(&fonts), icons()) {
            Ok(mut p) => {
                p.set_reduce_motion(self.reduce_motion);
                self.panel = Some(p);
            }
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
                    && !g.redraw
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
                timer |= std::mem::take(&mut g.redraw);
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
        self.panel_drawn = None;
        self.panel_blink_at = None;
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
                // The closed view comes a moment later: a frame before it must not draw what
                // was just hidden, nothing would take it away again.
                if let Some(v) = &mut self.view {
                    close_view(v);
                }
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
                if let Some(p) = &mut self.panel {
                    p.set_reduce_motion(reduce_motion);
                }
            }
            RenderCmd::Pinned(cmd) => self.pinned_cmd(b, cmd),
            RenderCmd::PinnedMouse { id, mouse } => self.pinned_mouse(id, mouse),
            RenderCmd::FieldMouse(mouse) => self.field_mouse(mouse),
            RenderCmd::PanelMoved(pos) => self.panel_moved(pos),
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
        if let Some(p) = &mut self.panel {
            p.forget_loading();
        }
        self.field_anchor = None;
        self.panel_dragged_field = None;
        self.last_field_y_px = 0.0;
        self.reported_field_pos = None;
        self.pin_rect = None;
        self.menu_field = None;
        self.menu_anchor = None;
        self.panel_drawn = None;
        self.panel_blink_at = None;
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
            blurred: false,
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
    fn pinned_hit(&self, id: FieldId, x: i32, drag: bool) -> Option<usize> {
        let d = self.pinned.get(&id.0)?;
        let (geom, r) = (d.geom?, d.renderer.as_ref()?);
        let bx = if drag {
            drag_x(x, geom, d.dpi)
        } else {
            ((x as f32 - geom.view.x) + geom.scroll).max(0.0)
        };
        Some(r.hit_offset(&d.text.text, bx, &self.theme, d.dpi))
    }

    /// Caret offset under panel-window `x` in the menu field's text.
    fn menu_hit(&self, x: i32, drag: bool) -> Option<usize> {
        let (tv, geom, dpi) = self.menu_field.as_ref()?;
        let bx = if drag {
            drag_x(x, *geom, *dpi)
        } else {
            ((x as f32 - geom.view.x) + geom.scroll).max(0.0)
        };
        Some(self.panel.as_ref()?.hit_offset(&tv.text, bx, &self.theme, *dpi))
    }

    fn field_select(&self, anchor: usize, caret: usize) {
        self.inbox.msg(Msg::Platform(PlatformEvent::Ui {
            event: UiEvent::FieldSelect { anchor, caret },
            at: self.clock.now(),
        }));
    }

    fn set_field_pos(&mut self, pos: Point) {
        if self.reported_field_pos != Some(pos) {
            self.reported_field_pos = Some(pos);
            self.inbox.msg(Msg::Platform(PlatformEvent::Ui {
                event: UiEvent::FieldPos { pos },
                at: self.clock.now(),
            }));
        }
    }

    fn panel_moved(&mut self, pos: Point) {
        if self.panel.as_ref().is_some_and(PanelRenderer::list_only) {
            return;
        }
        let field_pos = Point::new(pos.x, pos.y + self.last_field_y_px);
        self.panel_origin = pos;
        self.panel_dragged_field = Some(field_pos);
        let anchor = Point::new(
            pos.x + self.panel_size.0 as f32 / 2.0,
            pos.y + self.panel_size.1 as f32 / 2.0,
        );
        if self.panel_only {
            self.panel_anchor = Some(anchor);
        } else {
            self.field_anchor = Some(anchor);
        }
        self.set_field_pos(field_pos);
    }

    fn field_mouse(&mut self, mouse: PinnedMouse) {
        match mouse {
            PinnedMouse::TextDown { x, clicks, shift, .. } => {
                if let (Some(off), Some((tv, _, _))) = (self.menu_hit(x, false), self.menu_field.as_ref()) {
                    let (drag_anchor, anchor, caret) = select_on_down(tv, off, clicks, shift);
                    self.menu_anchor = Some(drag_anchor);
                    self.field_select(anchor, caret);
                }
            }
            PinnedMouse::TextDrag { x, .. } => {
                if let (Some(drag_anchor), Some(off), Some((tv, _, _))) =
                    (self.menu_anchor, self.menu_hit(x, true), self.menu_field.as_ref())
                {
                    let (anchor, caret) = select_on_drag(&tv.text, drag_anchor, off);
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
            PinnedMouse::TextDown { x, clicks, shift, .. } => {
                if let Some(off) = self.pinned_hit(id, x, false)
                    && let Some(d) = self.pinned.get_mut(&id.0)
                {
                    let (drag_anchor, anchor, caret) = select_on_down(&d.text, off, clicks, shift);
                    d.anchor = Some(drag_anchor);
                    self.pinned_post(id, PinnedEvent::Select { anchor, caret });
                }
            }
            PinnedMouse::TextDrag { x, .. } => {
                if let Some(off) = self.pinned_hit(id, x, true)
                    && let Some(d) = self.pinned.get(&id.0)
                    && let Some(drag_anchor) = d.anchor
                {
                    let (anchor, caret) = select_on_drag(&d.text.text, drag_anchor, off);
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

    /// Nothing open: only a card, a toast, a pinned list, or direct search may be on screen.
    fn frame_closed(&mut self, b: &Backend, dynv: &DynView) -> bool {
        let field = dynv.field.is_some() || dynv.search.is_some();
        if dynv.card.is_none() && dynv.toast.is_none() && !field {
            if self.panel_only || self.panel_on {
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
        let origin = self.place_field(b, dynv, dpi, 0.0, work);
        self.track_pointer(b);
        let Some(panel) = &mut self.panel else {
            return false;
        };
        let (w, h) = panel.layout(dynv, &theme).size_px(dpi);
        let mut moved = false;
        if (w, h) != self.panel_size {
            log(b.overlay.resize(Surface::Panel, w, h), "resize panel");
            self.panel_size = (w, h);
            moved = true;
        }
        let anchor = match origin {
            Some(o) => Point::new(o.x + w as f32 / 2.0, o.y + h as f32 / 2.0),
            None => dynv
                .anchor
                .unwrap_or_else(|| Point::new(work.x + work.w / 2.0, work.y + work.h * 0.62)),
        };
        self.panel_origin = Point::new(anchor.x - w as f32 / 2.0, anchor.y - h as f32 / 2.0);
        let show_work = if self.panel_dragged_field.is_some() {
            Rect::default()
        } else {
            work
        };
        if !self.panel_only || self.panel_anchor != Some(anchor) {
            log(b.overlay.show_panel(show_work, anchor), "show panel");
            self.panel_only = true;
            self.panel_anchor = Some(anchor);
            moved = true;
        }
        let now = Instant::now();
        let mut key = PanelDrawn {
            dots: panel.loading_stages(now),
            dynv: dynv.clone(),
            theme: theme.clone(),
            dpi_bits: dpi.to_bits(),
            size: self.panel_size,
            pin_hover: panel.pin_hover(),
            list_only: panel.list_only(),
            slot: panel.slot(),
        };
        let due = self.panel_blink_at.is_some_and(|t| t <= now);
        if self.panel_on && !moved && self.panel_drawn.as_ref() == Some(&key) && !due {
            self.schedule_panel_wake(now);
            return false;
        }
        let mut out = None;
        log(
            b.overlay.with_buffer(Surface::Panel, &mut |mut buf| {
                out = Some(panel.render_at(dynv, &theme, dpi, &mut buf, now));
            }),
            "panel buffer",
        );
        let Some(frame) = out else { return false };
        let card = dynv.card.as_ref().map_or_else(
            || RequestId(dynv.toast.as_ref().map_or(0, |t| t.id)),
            |c| c.card,
        );
        key.dots = panel.loading_stages(now);
        self.panel_drawn = Some(key);
        self.note_menu_field(&frame, dynv, dpi);
        self.after_render(&frame, now);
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
    fn place_field(&mut self, b: &Backend, dynv: &DynView, dpi: f32, extent: f32, work: Rect) -> Option<Point> {
        let theme = &self.theme;
        let list_only = self.panel.as_ref()?.list_only();
        if dynv.field.is_none() && dynv.search.is_none() {
            if let Some(panel) = self.panel.as_mut() {
                panel.set_slot(None);
            }
            self.set_list_side(false);
            return None;
        }
        let at = dynv.field.as_ref().map_or(FieldPlace::TopThird, |f| f.place);
        let wanted = dynv.search.as_ref().map_or(0, |s| {
            let cap = if s.max_rows == 0 { theme.max_rows } else { s.max_rows };
            s.rows.len().min(cap)
        });
        let dragged = (!list_only).then_some(self.panel_dragged_field).flatten();
        let place_work = dragged
            .and_then(|p| b.displays.at_point(p).map(|m| m.work_area))
            .unwrap_or(work);
        let input = PlaceInput {
            place: at,
            centre: dynv.centre,
            wheel_extent: extent,
            work: place_work,
            field: (theme.search_width * dpi, theme.search_height * dpi),
            rows_wanted: wanted,
            row_h: theme.row_height * dpi,
            list_pad: haven_ui::panel::LIST_PAD * dpi,
            gap_below: haven_ui::panel::LIST_GAP_BELOW * dpi,
            gap_above: haven_ui::panel::LIST_GAP_ABOVE * dpi,
            wheel_gap: 12.0 * dpi,
        };
        let placed = match dragged {
            Some(pos) => place_at(&input, pos),
            None => place(&input),
        };
        let field_y = {
            let panel = self.panel.as_mut()?;
            panel.set_slot(Some(ListSlot { above: placed.above, rows: placed.rows }));
            panel.layout(dynv, theme).field_y.unwrap_or(0.0) * dpi
        };
        if !list_only {
            self.last_field_y_px = field_y;
            self.set_field_pos(Point::new(placed.field.x, placed.field.y));
        }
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
        self.menu_field = match (&frame.field, &dynv.field, &dynv.search) {
            (Some(geom), Some(field), _) => Some((field.text.clone(), *geom, dpi)),
            (Some(geom), None, Some(search)) => Some((
                TextView {
                    text: search.query.clone(),
                    caret: search.query.len(),
                    anchor: search.query.len(),
                },
                *geom,
                dpi,
            )),
            _ => None,
        };
    }

    fn schedule_panel_wake(&mut self, now: Instant) {
        let poll = self.pin_rect.map(|_| now + Duration::from_millis(80));
        let wait = min_instant(self.panel_blink_at, poll);
        self.wake = min_instant(self.wake, wait);
    }

    fn after_render(&mut self, frame: &haven_ui::panel::PanelFrame, now: Instant) {
        self.pin_rect = frame.pin;
        self.panel_blink_at = frame.redraw_in.map(|d| now + d);
        self.schedule_panel_wake(now);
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
        // When a picture that changes by itself (the music player) wants its next frame.
        let mut next_ms: Option<u64> = None;
        let stamp = self.clock.now();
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
            wheel.set_time(stamp);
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
            next_ms = next_ms.into_iter().chain(o.next_ms).min();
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
        let due = next_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
        self.wake = min_instant(self.wake, due);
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
        let origin = self.place_field(b, dynv, dpi, extent, work);
        self.track_pointer(b);
        let Some(panel) = &mut self.panel else {
            return false;
        };
        let lay = panel.layout(dynv, &self.theme);
        let empty = lay.is_empty();
        if empty {
            // Nothing to show: the window goes away, the wheel stays.
            if self.panel_on {
                b.overlay.hide_panel();
                self.panel_on = false;
            }
            panel.forget_loading();
            self.panel_drawn = None;
            self.panel_blink_at = None;
            self.panel_dragged_field = None;
            self.last_field_y_px = 0.0;
            self.reported_field_pos = None;
            self.pin_rect = None;
            self.menu_field = None;
            self.fade = None;
            self.sync_card_regions(b, RequestId(0), Vec::new());
            return false;
        }
        let (w, h) = lay.size_px(dpi);
        // A new size or place reaches the screen only with the next commit (one step, no jump).
        let mut moved = false;
        if (w, h) != self.panel_size {
            log(b.overlay.resize(Surface::Panel, w, h), "resize panel");
            self.panel_size = (w, h);
            moved = true;
        }
        if let Some(o) = origin {
            let anchor = Point::new(o.x + w as f32 / 2.0, o.y + h as f32 / 2.0);
            self.panel_origin = o;
            let show_work = if self.panel_dragged_field.is_some() {
                Rect::default()
            } else {
                work
            };
            if self.field_anchor != Some(anchor) {
                log(b.overlay.show_panel(show_work, anchor), "show panel");
                self.field_anchor = Some(anchor);
                moved = true;
            }
        }
        let now = Instant::now();
        let mut key = PanelDrawn {
            dots: panel.loading_stages(now),
            dynv: dynv.clone(),
            theme: self.theme.clone(),
            dpi_bits: dpi.to_bits(),
            size: self.panel_size,
            pin_hover: panel.pin_hover(),
            list_only: panel.list_only(),
            slot: panel.slot(),
        };
        let due = self.panel_blink_at.is_some_and(|t| t <= now);
        if self.panel_on && !moved && self.panel_drawn.as_ref() == Some(&key) && !due {
            self.schedule_panel_wake(now);
            if self.fade.is_some() {
                let alpha = self.fade_alpha();
                log(b.overlay.commit(Surface::Panel, None, alpha), "commit panel");
                return true;
            }
            return false;
        }
        let mut out = None;
        let theme = &self.theme;
        log(
            b.overlay.with_buffer(Surface::Panel, &mut |mut buf| {
                out = Some(panel.render_at(dynv, theme, dpi, &mut buf, now));
            }),
            "panel buffer",
        );
        let Some(frame) = out else { return false };
        key.dots = panel.loading_stages(now);
        self.panel_drawn = Some(key);
        self.note_menu_field(&frame, dynv, dpi);
        self.after_render(&frame, now);
        let card = dynv.card.as_ref().map_or(RequestId(0), |c| c.card);
        self.sync_card_regions(b, card, frame.buttons);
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

/// Leaves of an open view only what stays on screen without a menu: the pinned fields.
fn close_view(v: &mut View) {
    if v.dynamic.mode != ViewMode::Closed {
        let pinned = std::mem::take(&mut v.dynamic.pinned);
        *v = View::closed();
        v.dynamic.pinned = pinned;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use haven_api::{SearchView, TextView};
    use haven_testkit::{Call, FakePlatform};

    fn fake_backend(f: &FakePlatform) -> Backend {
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
            vsync: Arc::new(|| {}),
            set_raw_factor: Arc::new(|_| {}),
            set_hook_suspended: Arc::new(|_| {}),
            refresh_hotkey_hook: Arc::new(|| {}),
            system_animations: || true,
            fonts_dir: haven_ui::system_fonts_dir(),
            rebuild: None,
        }
    }

    #[test]
    fn a_place_waits_for_the_view_it_belongs_to() {
        let handle = RenderHandle {
            shared: Arc::new(Shared {
                m: Mutex::new(Mailbox::default()),
                cv: Condvar::new(),
            }),
            join: Mutex::new(None),
        };
        let show = || {
            RenderCmd::Overlay(OverlayCmd::Show(haven_api::Placement {
                monitor: haven_testkit::fixtures::std_monitor(1.0),
                centre: Point::new(500.0, 500.0),
                radius: 100.0,
                level: 0,
            }))
        };
        handle.send(show());
        assert!(handle.lock().cmds.is_empty(), "the wheel on screen keeps its window");
        handle.present(View::closed());
        assert_eq!(handle.lock().cmds.len(), 1);
        // A wheel hidden before its view came is not shown by the next one.
        handle.lock().cmds.clear();
        handle.send(show());
        handle.send(RenderCmd::Overlay(OverlayCmd::Hide));
        handle.present(View::closed());
        let cmds = std::mem::take(&mut handle.lock().cmds);
        assert!(matches!(cmds[..], [RenderCmd::Overlay(OverlayCmd::Hide)]));
    }

    fn make_render(f: &FakePlatform) -> Option<(Render, Backend, crossbeam_channel::Receiver<Inbound>)> {
        let b = fake_backend(f);
        let shared = Arc::new(Shared {
            m: Mutex::new(Mailbox::default()),
            cv: Condvar::new(),
        });
        let (inbox, rx) = Inbox::channel();
        let trace = Arc::new(Trace::default());
        let sb = SharedBackend::new(fake_backend(f));
        let mut r = Render::new(
            shared,
            sb,
            inbox,
            Arc::new(crate::backend::MonoClock::new()),
            trace,
            PathBuf::new(),
        );
        r.init_renderers();
        r.panel.as_ref()?;
        Some((r, b, rx))
    }

    /// The message under the wheel must go with it, however late the closed view comes.
    #[test]
    fn a_message_does_not_come_back_after_the_wheel_closed() {
        let f = FakePlatform::new(haven_api::Capabilities::default());
        let Some((mut r, _b, _rx)) = make_render(&f) else {
            return;
        };
        let open = || {
            let menu = haven_ui::demo::menu("main", haven_ui::demo::slots(4, &[], &[]), 1.0);
            let mut v = haven_ui::demo::open_view(&Arc::new(menu), None, Point::default());
            v.dynamic.mode = ViewMode::Sticky;
            v.dynamic.toast = Some(haven_api::ToastView::plain(haven_api::ToastKind::Info, "main (1 of 6)"));
            v
        };
        let hide = || RenderCmd::Overlay(OverlayCmd::Hide);
        let commits = || {
            let calls = f.calls();
            calls.iter().filter(|c| matches!(c, Call::Commit(Surface::Panel, ..))).count()
        };
        r.step(Vec::new(), Some(Box::new(open())), false);
        assert_eq!(commits(), 1, "the message is on screen");
        // The thread wakes between the hide and the view that follows it.
        r.step(vec![hide()], None, false);
        r.step(Vec::new(), None, true);
        assert_eq!(commits(), 1, "drawn again after the hide");
        // The same with an open view that was still waiting when the hide came.
        let handle = RenderHandle { shared: Arc::clone(&r.shared), join: Mutex::new(None) };
        handle.present(open());
        handle.send(hide());
        let (cmds, view) = {
            let mut m = handle.lock();
            (std::mem::take(&mut m.cmds), m.view.take())
        };
        r.step(cmds, view, false);
        assert_eq!(commits(), 1, "a waiting view brought the message back");
    }

    #[test]
    fn mouse_selection_clicks_shift_and_word_drag() {
        let tv = TextView {
            text: "hello привет world".into(),
            anchor: 0,
            caret: "hello привет world".len(),
        };
        // Single click on pre-selected text collapses to clicked offset
        let (da, a, c) = select_on_down(&tv, 2, 1, false);
        assert_eq!((da, a, c), (DragAnchor::Char(2), 2, 2));
        assert_eq!(select_on_drag(&tv.text, da, 5), (2, 5));

        // Shift+click keeps existing anchor
        let tv_mid = TextView {
            text: tv.text.clone(),
            anchor: 6,
            caret: 6,
        };
        let (da, a, c) = select_on_down(&tv_mid, 2, 1, true);
        assert_eq!((da, a, c), (DragAnchor::Char(6), 6, 2));

        // Double-click EN word + drag right into RU word and left
        let (da, a, c) = select_on_down(&tv, 1, 2, false);
        assert_eq!(&tv.text[a..c], "hello");
        let ru_off = tv.text.find("привет").unwrap() + 2;
        let (a2, c2) = select_on_drag(&tv.text, da, ru_off);
        assert_eq!(&tv.text[a2..c2], "hello привет");

        // Double-click RU word + drag left into EN word
        let (da_ru, a_ru, c_ru) = select_on_down(&tv, ru_off, 2, false);
        assert_eq!(&tv.text[a_ru..c_ru], "привет");
        let (a3, c3) = select_on_drag(&tv.text, da_ru, 1);
        assert_eq!(a3, c_ru);
        assert_eq!(c3, 0);
        assert_eq!(&tv.text[c3..a3], "hello привет");

        // Triple-click selects all
        let (da_all, a_all, c_all) = select_on_down(&tv, 3, 3, false);
        assert_eq!((da_all, a_all, c_all), (DragAnchor::All, 0, tv.text.len()));
        assert_eq!(select_on_drag(&tv.text, da_all, 1), (0, tv.text.len()));
    }

    #[test]
    fn drag_x_auto_scrolls_past_left_and_right_edges() {
        let geom = FieldGeom {
            view: Rect::new(20.0, 0.0, 200.0, 52.0),
            scroll: 100.0,
        };
        // Inside view: exact mapping
        assert!((drag_x(70, geom, 1.0) - 150.0).abs() < 1e-3);
        // Left of view: scrolls left from scroll
        assert!(drag_x(19, geom, 1.0) < 100.0);
        assert!(drag_x(-200, geom, 1.0) >= 76.0);
        // Right of view: scrolls right past scroll + view.w
        assert!(drag_x(221, geom, 1.0) > 300.0);
        assert!(drag_x(600, geom, 1.0) <= 324.0);
    }

    #[test]
    fn a_loading_row_schedules_its_first_dot() {
        let f = FakePlatform::new(haven_api::Capabilities::default());
        let Some((mut r, b, _rx)) = make_render(&f) else {
            return;
        };
        let mut search = search_with_rows(1);
        search.rows[0].loading = true;
        let dynv = DynView {
            mode: ViewMode::Search,
            search: Some(search),
            ..DynView::default()
        };
        assert!(r.frame_closed(&b, &dynv));
        let due = r.panel_blink_at.expect("a repaint is scheduled");
        // sooner than the caret blink
        assert!(due <= Instant::now() + Duration::from_millis(100));
        assert!(r.wake.is_some_and(|w| w <= due));
    }

    #[test]
    fn frame_closed_populates_menu_field_and_skips_idle_repaint() {
        let f = FakePlatform::new(haven_api::Capabilities::default());
        let Some((mut r, b, _rx)) = make_render(&f) else {
            return;
        };
        // Direct search view (menu is None -> goes through frame_closed)
        let dynv = DynView {
            mode: ViewMode::Search,
            field: Some(FieldView {
                text: TextView {
                    text: "hello world".into(),
                    caret: 5,
                    anchor: 0,
                },
                active: true,
                blurred: false,
                place: FieldPlace::TopThird,
                can_pin: true,
            }),
            ..DynView::default()
        };
        assert!(r.frame_closed(&b, &dynv), "first frame commits");
        let (tv, geom, _dpi) = r.menu_field.as_ref().expect("menu_field populated in frame_closed");
        assert_eq!(tv.text, "hello world");
        assert_eq!((tv.anchor, tv.caret), (0, 5));
        assert!(geom.view.w > 100.0);

        let commits_after_first = f
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Commit(Surface::Panel, ..)))
            .count();
        assert_eq!(commits_after_first, 1);

        // Second call with identical state before blink_at must skip repaint & commit
        assert!(!r.frame_closed(&b, &dynv), "idle second frame skips repaint");
        let commits_after_second = f
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Commit(Surface::Panel, ..)))
            .count();
        assert_eq!(commits_after_second, 1, "no extra commit while idle");

        // Also check fallback when only dynv.search is present (dynv.field = None)
        let dynv_search = DynView {
            mode: ViewMode::Search,
            search: Some(SearchView {
                query: "calc".into(),
                ..SearchView::default()
            }),
            ..DynView::default()
        };
        assert!(r.frame_closed(&b, &dynv_search));
        let (tv2, _, _) = r.menu_field.as_ref().expect("menu_field populated from search.query");
        assert_eq!(tv2.text, "calc");
    }

    fn search_with_rows(n: usize) -> SearchView {
        SearchView {
            query: "app".into(),
            rows: (0..n)
                .map(|i| haven_api::SearchRow {
                    id: i.to_string(),
                    loading: false,
                    title: format!("Item {i}"),
                    subtitle: None,
                    icon: None,
                    dim: false,
                    new: false,
                    plugin: "launcher".into(),
                })
                .collect(),
            selected: (n > 0).then_some(0),
            max_rows: 8,
            ..SearchView::default()
        }
    }

    fn drain_field_pos(rx: &crossbeam_channel::Receiver<Inbound>) -> Vec<Point> {
        let mut out = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let Inbound::Msg(Msg::Platform(PlatformEvent::Ui {
                event: UiEvent::FieldPos { pos },
                ..
            })) = msg
            {
                out.push(pos);
            }
        }
        out
    }

    #[test]
    fn unpinned_drag_persists_across_list_resize_without_auto_pinning() {
        let f = FakePlatform::new(haven_api::Capabilities::default());
        let Some((mut r, b, rx)) = make_render(&f) else {
            return;
        };
        let make_view = |rows: usize| DynView {
            mode: ViewMode::Search,
            field: Some(FieldView {
                text: TextView {
                    text: "app".into(),
                    caret: 3,
                    anchor: 3,
                },
                active: true,
                blurred: false,
                place: FieldPlace::TopThird,
                can_pin: true,
            }),
            search: Some(search_with_rows(rows)),
            ..DynView::default()
        };

        assert!(r.frame_closed(&b, &make_view(1)));
        let initial_pos = drain_field_pos(&rx);
        assert_eq!(initial_pos.len(), 1, "initial FieldPos reported once");

        // Drag unpinned panel to (350, 220)
        r.panel_moved(Point::new(350.0, 220.0));
        assert_eq!(drain_field_pos(&rx), vec![Point::new(350.0, 220.0)]);
        assert!(
            !f.calls().iter().any(|c| matches!(c, Call::PinnedCreate(..))),
            "dragging unpinned panel must not auto-pin"
        );

        // List grows from 1 row to 5 rows: field stays at (350, 220), no snap back
        assert!(r.frame_closed(&b, &make_view(5)));
        assert_eq!(r.panel_origin, Point::new(350.0, 220.0));
        assert_eq!(r.panel_dragged_field, Some(Point::new(350.0, 220.0)));
        assert!(drain_field_pos(&rx).is_empty(), "unchanged FieldPos is deduped");
        assert!(
            !f.calls().iter().any(|c| matches!(c, Call::PinnedCreate(..))),
            "resizing after drag must not auto-pin"
        );

        // Drag near bottom of monitor so list flips above the field
        r.panel_moved(Point::new(350.0, 960.0));
        assert!(r.frame_closed(&b, &make_view(2)));
        let y_two_rows = r.panel_origin.y;
        assert!(y_two_rows < 960.0, "list is above the field");
        assert!(r.frame_closed(&b, &make_view(4)));
        assert!(
            r.panel_origin.y < y_two_rows,
            "panel top shifts upward as list grows above"
        );
        assert_eq!(
            r.panel_dragged_field,
            Some(Point::new(350.0, 960.0)),
            "field stays anchored at dragged top-left"
        );

        // Hide resets drag state
        r.after_hide(&b);
        assert_eq!(r.panel_dragged_field, None);
    }

    #[test]
    fn a_player_asks_for_frames_only_while_something_moves() {
        let f = FakePlatform::new(haven_api::Capabilities::default());
        let Some((mut r, _b, _rx)) = make_render(&f) else {
            return;
        };
        let mut menu = haven_ui::demo::menu("player", haven_ui::demo::slots(8, &[], &[]), 1.0);
        menu.player = true;
        let placement = Placement {
            monitor: haven_api::MonitorInfo {
                id: haven_api::MonitorId(1),
                rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                work_area: Rect::new(0.0, 0.0, 1920.0, 1040.0),
                dpi_scale: haven_api::DpiScale(1.0),
                refresh_hz: 60,
                primary: true,
            },
            centre: Point::new(500.0, 500.0),
            radius: 150.0,
            level: 0,
        };
        let view = |playing: bool| {
            let mut v = haven_ui::demo::open_view(&Arc::new(menu.clone()), None, Point::default());
            v.dynamic.mode = ViewMode::Sticky;
            v.dynamic.player = Some(haven_api::PlayerView {
                track: Arc::new(haven_api::PlayerTrack {
                    id: "t".into(),
                    title: Some("Night Ferry".into()),
                    artist: None,
                    image: None,
                }),
                playing,
                length_ms: Some(200_000),
                position_ms: 1000,
                at: r.clock.now(),
                rate: 1.0,
                volume: None,
                hint: None,
                in_hole: false,
                turn: None,
                can_turn: true,
                look: haven_api::PlayerLook::default(),
            });
            v
        };
        let (playing, paused) = (view(true), view(false));
        let soon = |w: Instant| w <= Instant::now() + Duration::from_millis(40);
        let show = RenderCmd::Overlay(OverlayCmd::Show(placement));
        r.step(vec![show], Some(Box::new(playing.clone())), false);
        // past the open animation
        thread::sleep(Duration::from_millis(400));
        r.step(Vec::new(), None, true);
        assert!(!r.animating);
        assert!(r.wake.is_some_and(soon), "a turning record wants its next frame");
        r.step(Vec::new(), Some(Box::new(paused)), false);
        thread::sleep(Duration::from_millis(400));
        r.step(Vec::new(), None, true);
        assert!(!r.animating);
        assert_eq!(r.wake, None, "a paused player costs nothing");
        r.step(Vec::new(), Some(Box::new(playing)), false);
        assert!(r.wake.is_some());
        r.step(vec![RenderCmd::Overlay(OverlayCmd::Hide)], None, false);
        r.step(Vec::new(), Some(Box::new(View::closed())), false);
        assert!(!r.animating);
        assert_eq!(r.wake, None, "a closed menu costs nothing");
    }
}
