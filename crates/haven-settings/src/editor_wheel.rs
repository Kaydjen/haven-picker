//! The wheel of the menu pages: drawn by the renderer of haven with the picked item outlined,
//! and clicked, dragged and walked through with the keyboard.

use std::f32::consts::TAU;
use std::path::PathBuf;
use std::sync::Arc;

use haven_api::{MenuView, Os, PixelBuffer, PlayerLook, Point, ViewMode};
use haven_core::resolve::{ResolvedAction, resolve_config};
use haven_ui::theme::Theme;
use haven_ui::wheel::{Geom, geometry, slot_at_angle};
use haven_ui::{FsIcons, WheelRenderer};
use tiny_skia::{Color, Paint, PathBuilder, PixmapMut, Stroke, Transform};

use crate::host::Host;
use crate::preview::{Picture, player_look, sample_cover, sample_player};
use crate::state::{App, PreviewSpec, UiEvent};

const CAPTION: &str = "Click an item to change it, drag it to another place, click the centre for \
                       its own settings and the hotkey.";
const CAPTION_OPEN: &str = " Double-click opens the smaller wheel.";

/// What of the wheel is edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditShot {
    /// The items with smaller wheels that were opened.
    pub path: Vec<usize>,
    pub pick: Option<usize>,
    /// Where a dragged item would land.
    pub target: Option<usize>,
}

/// The wheel reached through `path`, at its own size; as much of the path as haven takes.
fn view_at(text: &str, os: Os, menu: &str, path: &[usize]) -> Option<MenuView> {
    look_at(text, os, menu, path).map(|(view, _)| view)
}

/// The same with the look of the music player, if this wheel shows one.
fn look_at(
    text: &str,
    os: Os,
    menu: &str,
    path: &[usize],
) -> Option<(MenuView, Option<PlayerLook>)> {
    let mut config = haven_config::parse(text, os).ok()?.config;
    // A folder is edited as a wheel of its own, however haven shows it.
    config.tuning.semicircle_folders = false;
    let (menus, _) = resolve_config(&config, 1);
    let mut wheel = &menus
        .iter()
        .find(|(id, _)| id.to_string() == menu)?
        .1
        .wheel;
    for &i in path {
        match wheel.slots.get(i).and_then(|s| s.action.as_ref()) {
            Some(ResolvedAction::Submenu(inner)) => wheel = inner,
            _ => break,
        }
    }
    let mut view = (*wheel.view).clone();
    view.scale = 1.0;
    let look = player_look(&config).filter(|_| view.player);
    view.player = look.is_some();
    Some((view, look))
}

/// What is under a point of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Centre,
    Item(usize),
    Outside,
}

/// `across` and `down` run from -1 to 1 across the picture.
fn spot(view: &MenuView, across: f32, down: f32) -> Spot {
    #[allow(clippy::cast_precision_loss)]
    let extent = WheelRenderer::extent(view).max(1) as f32;
    let geom = geometry(view, &Theme::resolve(&view.theme));
    let at = Point::new(across * extent, down * extent);
    let radius = at.x.hypot(at.y);
    if radius < geom.inner {
        return Spot::Centre;
    }
    match slot_at_angle(&view.slots, (at - Point::new(0.0, 0.0)).angle_deg()) {
        Some(index) if radius <= geom.outer * 1.15 => Spot::Item(index),
        _ => Spot::Outside,
    }
}

fn point(value: &str) -> Option<(f32, f32)> {
    let (x, y) = value.split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

impl<H: Host> App<H> {
    pub(crate) fn spot_at(&self, (x, y): (f32, f32)) -> Option<Spot> {
        let view = view_at(
            &self.doc.shown(),
            self.os,
            &self.menu_name(),
            &self.menu.path,
        )?;
        Some(spot(&view, x, y))
    }

    /// Actions whose name starts with `wheel-`.
    pub(crate) fn wheel_command(&mut self, c: &UiEvent) -> Option<String> {
        match c.name.as_str() {
            // Nothing is sent as the place when the pointer leaves the wheel.
            "wheel-hover" => self.menu.hover = point(&c.value),
            "wheel-press" => {
                self.menu.drag = match self.spot_at(point(&c.value)?)? {
                    Spot::Item(i) => Some((i, None)),
                    _ => None,
                };
            }
            // Sent once the pointer has moved far enough to mean a drag.
            "wheel-drag" => {
                let under = self.spot_at(point(&c.value)?)?;
                if let Some((from, target)) = &mut self.menu.drag {
                    *target = match under {
                        Spot::Item(i) => Some(i),
                        _ => None,
                    };
                    let from = *from;
                    self.pick_item(Some(from));
                }
            }
            "wheel-drop" => {
                let under = self.spot_at(point(&c.value)?)?;
                match self.menu.drag.take() {
                    Some((from, Some(to))) if from != to => {
                        self.pick_item(Some(from));
                        return self.move_item(from, to);
                    }
                    _ => {}
                }
                match under {
                    Spot::Item(i) => self.pick_item(Some(i)),
                    Spot::Centre if self.menu.path.is_empty() => self.pick_item(None),
                    Spot::Centre => {
                        return self.menu_command(&UiEvent::new("menu-up", "", ""));
                    }
                    Spot::Outside => {}
                }
            }
            "wheel-double" => {
                if let Spot::Item(i) = self.spot_at(point(&c.value)?)? {
                    self.pick_item(Some(i));
                    return self.menu_command(&UiEvent::new("menu-enter", "", ""));
                }
            }
            "wheel-key" => return self.wheel_key(&c.value),
            _ => {}
        }
        None
    }

    fn wheel_key(&mut self, key: &str) -> Option<String> {
        let len = self.menu_level(&self.doc.shown()).slots.len();
        if len == 0 {
            return None;
        }
        let pick = self.menu.pick;
        let button = |name: &str| UiEvent::new(name, "", "");
        match key {
            "next" => self.pick_item(Some(pick.map_or(0, |i| (i + 1) % len))),
            "prev" => self.pick_item(Some(pick.map_or(len - 1, |i| (i + len - 1) % len))),
            "move-next" => return self.item_command(&button("item-move-on")),
            "move-prev" => return self.item_command(&button("item-move-back")),
            "enter" => return self.menu_command(&button("menu-enter")),
            "delete" => return self.item_command(&button("item-delete")),
            "up" if !self.menu.path.is_empty() => return self.menu_command(&button("menu-up")),
            "up" => self.pick_item(pick.is_none().then_some(0)),
            _ => {}
        }
        None
    }

    /// What the wheel of the current menu page shows.
    pub(crate) fn edit_shot(&self) -> PreviewSpec {
        PreviewSpec {
            kind: crate::view::PreviewKind::Edit,
            text: self.doc.shown(),
            menu: Some(self.menu_name()),
            pointer: None,
            edit: Some(EditShot {
                path: self.menu.path.clone(),
                pick: self.menu.pick,
                target: self.menu.drag.and_then(|(_, to)| to),
            }),
        }
    }
}

/// Draws the wheel of the menu pages.
pub struct EditPainter {
    renderer: Option<WheelRenderer>,
    os: Os,
    clock: u64,
    cover: Option<String>,
    /// Counts the pictures: the renderer keeps what it built of a revision.
    rev: u64,
}

impl EditPainter {
    /// `base` is the folder that relative icon paths start from.
    pub fn new(base: Option<PathBuf>, os: Os) -> Self {
        let renderer = haven_ui::demo::load_fonts()
            .map(|fonts| WheelRenderer::new(Arc::new(fonts), Box::new(FsIcons { base })));
        Self {
            renderer,
            os,
            clock: 0,
            cover: sample_cover(),
            rev: 0,
        }
    }

    /// The wheel of `spec` in a square of `side` pixels.
    pub fn draw(&mut self, spec: &PreviewSpec, side: u32) -> Option<Picture> {
        if side < 16 {
            return None;
        }
        let edit = spec.edit.as_ref()?;
        let renderer = self.renderer.as_mut()?;
        let menu = spec.menu.as_deref()?;
        let (mut view, look) = look_at(&spec.text, self.os, menu, &edit.path)?;
        let opens = edit.pick.is_some_and(|i| {
            view_at(&spec.text, self.os, menu, &edit.path)
                .zip(view_at(
                    &spec.text,
                    self.os,
                    menu,
                    &[edit.path.as_slice(), &[i]].concat(),
                ))
                .is_some_and(|(here, inside)| here.slots != inside.slots)
        });
        let geom = geometry(&view, &Theme::resolve(&view.theme));
        #[allow(clippy::cast_precision_loss)]
        let scale = side as f32 / (2.0 * WheelRenderer::extent(&view).max(1) as f32);
        view.scale = scale;
        self.rev += 1;
        view.theme_rev = self.rev;
        let view = Arc::new(view);
        #[allow(clippy::cast_precision_loss)]
        let half = side as f32 / 2.0;

        let hot = edit.target.filter(|i| *i < view.slots.len());
        let mut shown = haven_ui::demo::open_view(&view, hot, Point::new(0.0, 0.0));
        shown.dynamic.hot_progress = if hot.is_some() { 1.0 } else { 0.0 };
        if let Some(look) = look {
            // The player shows on a wheel that stays open by itself.
            shown.dynamic.mode = ViewMode::Sticky;
            shown.dynamic.player = Some(sample_player(look, self.cover.clone()));
        }
        let stride = side as usize * 4;
        let mut data = vec![0; stride * side as usize];
        renderer.invalidate(0);
        for _ in 0..2 {
            self.clock += 10_000;
            renderer.frame(
                &shown,
                self.clock,
                &mut PixelBuffer {
                    width: side,
                    height: side,
                    stride,
                    data: &mut data,
                },
            );
            renderer.wait_covers();
        }
        // The renderer writes BGRA.
        for pixel in data.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut pixmap = PixmapMut::from_bytes(&mut data, side, side)?;
        outline(&mut pixmap, &view, &geom, edit.pick, half, scale);
        let mut caption = CAPTION.to_owned();
        if opens {
            caption.push_str(CAPTION_OPEN);
        }
        Some(Picture {
            side,
            rgba: data,
            caption,
        })
    }
}

/// A white line around the picked item, or around the centre.
fn outline(
    pixmap: &mut PixmapMut<'_>,
    view: &MenuView,
    geom: &Geom,
    pick: Option<usize>,
    half: f32,
    scale: f32,
) {
    let mut path = PathBuilder::new();
    match pick.and_then(|i| geom.slots.get(i)) {
        Some(slot) => {
            let gap = Theme::resolve(&view.theme).gap / 2.0 + 1.0;
            let (inner, outer) = ((slot.r_in + 1.0) * scale, (slot.r_out - 1.0) * scale);
            // Angles run clockwise from the top.
            let at = |angle: f32, r: f32| (half + r * angle.sin(), half - r * angle.cos());
            let arc = |path: &mut PathBuilder, r: f32, back: bool, first: bool| {
                let inset = gap * scale / r.max(1.0);
                let from = slot.a0 / 360.0 * TAU + inset;
                let to = slot.a1 / 360.0 * TAU - inset;
                for step in 0..=48_u8 {
                    let t = f32::from(step) / 48.0;
                    let t = if back { 1.0 - t } else { t };
                    let (x, y) = at(from + (to - from) * t, r);
                    if first && step == 0 {
                        path.move_to(x, y);
                    } else {
                        path.line_to(x, y);
                    }
                }
            };
            arc(&mut path, outer, false, true);
            arc(&mut path, inner, true, false);
            path.close();
        }
        None => path.push_circle(half, half, (geom.inner - 3.0).max(4.0) * scale),
    }
    let Some(path) = path.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(255, 255, 255, 255));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: (2.0 * scale).max(2.0),
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_shows_folders_as_wheels_of_their_own() {
        let slot = |id: &str, action: &str| {
            format!("[[menus.main.slots]]\nid = \"{id}\"\naction = {{ {action} }}\n")
        };
        let open = "type = \"open\", target = \"x\"";
        let inside: Vec<String> = (0..4)
            .map(|i| format!("{{ id = \"b{i}\", action = {{ {open} }} }}"))
            .collect();
        let folder = format!("type = \"submenu\", items = [{}]", inside.join(", "));
        let mut text = String::from("[tuning]\nsemicircle_folders = true\n[menus.main]\n");
        text.push_str(&slot("f", &folder));
        for i in 0..3 {
            text.push_str(&slot(&format!("a{i}"), open));
        }
        let view = view_at(&text, Os::current(), "main", &[0]).expect("the folder");
        assert!(!view.band);
        assert_eq!(view.slots.len(), 4);
        assert!((view.slots[0].span.end - view.slots[0].span.start - 90.0).abs() < 1e-3);
    }
}
