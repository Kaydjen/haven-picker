//! The one place that converts between the compositor's logical coordinates and the core's
//! physical pixels of a virtual desktop.
//!
//! Wayland places outputs in logical units, and each output has its own scale, so there is no
//! single pixel grid. Here a monitor keeps its real pixel size, and its top-left corner is its
//! logical position times the largest scale of all monitors. Monitors then never overlap, and
//! with equal scales they touch exactly as in the system settings. With different scales there
//! can be gaps between them; no point inside a monitor is affected.

use haven_api::{DpiScale, MonitorId, MonitorInfo, Point, Rect, Vector};

/// One output as the compositor describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// Name of the `wl_output` global.
    pub id: u32,
    /// Connector name, e.g. `DP-1`.
    pub name: String,
    pub logical_position: (i32, i32),
    pub logical_size: (i32, i32),
    /// Size of the current mode in pixels, before the output is rotated.
    pub mode: (i32, i32),
    /// Turned by 90 or 270 degrees.
    pub rotated: bool,
    /// Refresh rate of the current mode in mHz.
    pub refresh_mhz: i32,
    /// The part that panels leave free, in logical units from the top-left corner.
    pub work: Option<Rect>,
}

/// The id of the monitor on connector `name`, the same across restarts and replugs: FNV-1a,
/// 64 bit. An output without a name is known by its `wl_output` global `global` only.
pub(crate) fn monitor_id(name: &str, global: u32) -> MonitorId {
    if name.is_empty() {
        return MonitorId(u64::from(global));
    }
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    MonitorId(hash)
}

/// `work` in the pixels of a monitor at `rect`; the whole of it while nothing is known.
fn work_area(rect: Rect, scale: f32, work: Option<Rect>) -> Rect {
    let Some(work) = work else { return rect };
    let px = |v: f32| (v * scale).round();
    let x = px(work.x).clamp(0.0, rect.w);
    let y = px(work.y).clamp(0.0, rect.h);
    let w = px(work.w).min(rect.w - x);
    let h = px(work.h).min(rect.h - y);
    if w <= 0.0 || h <= 0.0 {
        return rect;
    }
    Rect::new(rect.x + x, rect.y + y, w, h)
}

#[derive(Debug, Clone, PartialEq)]
struct Screen {
    name: String,
    logical: Rect,
    info: MonitorInfo,
}

/// All monitors, the primary one first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    screens: Vec<Screen>,
}

/// Physical pixels per logical pixel. The logical size is rounded to whole pixels, so the ratio
/// is rounded to the 1/120 steps that Wayland scales come in.
fn scale_of(pixels: i32, logical: i32) -> f32 {
    if pixels <= 0 || logical <= 0 {
        return 1.0;
    }
    (pixels as f32 / logical as f32 * 120.0).round() / 120.0
}

impl Layout {
    /// `order` holds connector names, the primary monitor first; without it the first output is
    /// the primary one.
    pub fn new(outputs: &[Output], order: &[String]) -> Self {
        let sized: Vec<_> = outputs
            .iter()
            .map(|o| {
                let (w, h) = if o.rotated {
                    (o.mode.1, o.mode.0)
                } else {
                    o.mode
                };
                (o, w, h, scale_of(w, o.logical_size.0))
            })
            .collect();
        let origin_scale = sized.iter().map(|s| s.3).fold(1.0, f32::max);
        let mut screens: Vec<Screen> = sized
            .into_iter()
            .map(|(o, w, h, scale)| {
                let (x, y) = o.logical_position;
                let rect = Rect::new(
                    (x as f32 * origin_scale).round(),
                    (y as f32 * origin_scale).round(),
                    w as f32,
                    h as f32,
                );
                Screen {
                    name: o.name.clone(),
                    logical: Rect::new(
                        x as f32,
                        y as f32,
                        o.logical_size.0 as f32,
                        o.logical_size.1 as f32,
                    ),
                    info: MonitorInfo {
                        id: monitor_id(&o.name, o.id),
                        rect,
                        work_area: work_area(rect, scale, o.work),
                        dpi_scale: DpiScale(scale),
                        refresh_hz: u32::try_from((o.refresh_mhz + 500) / 1000).unwrap_or(0),
                        primary: false,
                    },
                }
            })
            .collect();
        let primary = order
            .iter()
            .find_map(|name| screens.iter().position(|s| &s.name == name))
            .unwrap_or(0);
        if primary < screens.len() {
            screens[..=primary].rotate_right(1);
            screens[0].info.primary = true;
        }
        Self { screens }
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.screens.iter().map(|s| s.info.clone()).collect()
    }

    /// The part of a movement `by` that the cursor at `p` cannot follow, because no monitor goes
    /// on in that direction: each axis is all of `by` or zero.
    pub fn held_back(&self, p: Point, by: Vector) -> Vector {
        // The cursor rests up to one logical pixel inside the edge.
        let step = |v: f32| {
            let scale = self.at_point(p).map_or(1.0, |m| m.dpi_scale.0);
            v.signum() * 2.0 * scale
        };
        let stuck = |to: Point| self.at_point(to).is_none();
        Vector::new(
            if by.dx != 0.0 && stuck(Point::new(p.x + step(by.dx), p.y)) { by.dx } else { 0.0 },
            if by.dy != 0.0 && stuck(Point::new(p.x, p.y + step(by.dy))) { by.dy } else { 0.0 },
        )
    }

    pub fn at_point(&self, p: Point) -> Option<MonitorInfo> {
        self.screens
            .iter()
            .find(|s| s.info.rect.contains(p))
            .map(|s| s.info.clone())
    }

    /// The logical rectangle of a monitor in the compositor's space.
    pub fn logical_rect(&self, id: MonitorId) -> Option<Rect> {
        self.screens
            .iter()
            .find(|s| s.info.id == id)
            .map(|s| s.logical)
    }

    /// A point given in logical units from the top-left corner of monitor `id` (what a surface
    /// covering that monitor reports), in virtual-desktop pixels.
    pub fn to_physical(&self, id: MonitorId, x: f64, y: f64) -> Option<Point> {
        let s = self.screens.iter().find(|s| s.info.id == id)?;
        let scale = s.info.dpi_scale.0;
        Some(Point::new(
            s.info.rect.x + x as f32 * scale,
            s.info.rect.y + y as f32 * scale,
        ))
    }

    /// Like `to_physical`, for a point that may lie beyond monitor `id`: it then counts for
    /// the monitor it is on.
    pub fn from_logical(&self, id: MonitorId, x: f64, y: f64) -> Option<Point> {
        let origin = self.logical_rect(id)?;
        let (gx, gy) = (origin.x + x as f32, origin.y + y as f32);
        let on = self
            .screens
            .iter()
            .find(|s| s.logical.contains(Point::new(gx, gy)))
            .map_or(id, |s| s.info.id);
        let there = self.logical_rect(on)?;
        self.to_physical(on, f64::from(gx - there.x), f64::from(gy - there.y))
    }

    /// The reverse of `to_physical`: the monitor of `p` and the logical offset from its top-left
    /// corner. A point on no monitor counts for the nearest one.
    pub fn to_local(&self, p: Point) -> Option<(MonitorId, f32, f32)> {
        let distance = |r: &Rect| {
            let dx = (r.x - p.x).max(p.x - r.right()).max(0.0);
            let dy = (r.y - p.y).max(p.y - r.bottom()).max(0.0);
            dx.hypot(dy)
        };
        let s = self
            .screens
            .iter()
            .find(|s| s.info.rect.contains(p))
            .or_else(|| {
                self.screens
                    .iter()
                    .min_by(|a, b| distance(&a.info.rect).total_cmp(&distance(&b.info.rect)))
            })?;
        let scale = s.info.dpi_scale.0;
        Some((
            s.info.id,
            (p.x - s.info.rect.x) / scale,
            (p.y - s.info.rect.y) / scale,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(id: u32, position: (i32, i32), logical: (i32, i32), mode: (i32, i32)) -> Output {
        Output {
            id,
            name: format!("DP-{id}"),
            logical_position: position,
            logical_size: logical,
            mode,
            rotated: false,
            refresh_mhz: 59_951,
            work: None,
        }
    }

    fn close(a: Point, b: Point) -> bool {
        (a - b).len() < 0.01
    }

    #[test]
    fn the_work_area_is_what_the_panels_leave_in_pixels() {
        let mut o = output(1, (100, 0), (1280, 720), (1920, 1080));
        o.work = Some(Rect::new(0.0, 30.0, 1280.0, 690.0));
        let m = &Layout::new(&[o], &[]).monitors()[0];
        assert_eq!(m.work_area, Rect::new(150.0, 45.0, 1920.0, 1035.0));
        assert_eq!(m.rect, Rect::new(150.0, 0.0, 1920.0, 1080.0));
    }

    #[test]
    fn one_monitor_at_scale_one_is_unchanged() {
        let l = Layout::new(&[output(1, (0, 0), (1920, 1080), (1920, 1080))], &[]);
        let m = &l.monitors()[0];
        assert_eq!(m.rect, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(m.work_area, m.rect);
        assert_eq!(m.dpi_scale, DpiScale(1.0));
        assert_eq!(m.refresh_hz, 60);
        assert!(m.primary);
        assert_eq!(l.to_physical(m.id, 12.5, 7.0), Some(Point::new(12.5, 7.0)));
    }

    #[test]
    fn only_a_movement_off_the_desktop_is_held_back() {
        let l = Layout::new(
            &[
                output(1, (0, 0), (1920, 1080), (1920, 1080)),
                output(2, (1920, 0), (1920, 1080), (1920, 1080)),
            ],
            &[],
        );
        let held = |x, y, dx, dy| l.held_back(Point::new(x, y), Vector::new(dx, dy));
        // Between the monitors and in the middle the cursor goes along.
        assert_eq!(held(1919.0, 500.0, 9.0, 4.0), Vector::default());
        assert_eq!(held(900.0, 500.0, -9.0, 4.0), Vector::default());
        // At the outer edges only the axis that is stuck, and only outwards.
        assert_eq!(held(3839.0, 500.0, 9.0, 4.0), Vector::new(9.0, 0.0));
        assert_eq!(held(3839.0, 500.0, -9.0, 4.0), Vector::default());
        assert_eq!(held(0.0, 1079.0, -3.0, 5.0), Vector::new(-3.0, 5.0));
    }

    #[test]
    fn a_scaled_monitor_has_its_real_pixel_size() {
        let l = Layout::new(&[output(1, (0, 0), (1280, 720), (1920, 1080))], &[]);
        let m = &l.monitors()[0];
        assert_eq!(m.rect, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(m.dpi_scale, DpiScale(1.5));
        assert_eq!(
            l.to_physical(m.id, 640.0, 360.0),
            Some(Point::new(960.0, 540.0))
        );
        assert_eq!(
            l.to_local(Point::new(960.0, 540.0)),
            Some((m.id, 640.0, 360.0))
        );
    }

    #[test]
    fn a_rounded_logical_size_gives_the_exact_scale() {
        // 2560x1440 at 175 %
        let l = Layout::new(&[output(1, (0, 0), (1463, 823), (2560, 1440))], &[]);
        assert_eq!(l.monitors()[0].dpi_scale, DpiScale(1.75));
    }

    #[test]
    fn equal_scales_keep_monitors_touching() {
        let l = Layout::new(
            &[
                output(1, (0, 0), (1280, 720), (1920, 1080)),
                output(2, (1280, 0), (1280, 720), (1920, 1080)),
            ],
            &[],
        );
        let m = l.monitors();
        assert_eq!(m[0].rect.right(), m[1].rect.x);
    }

    #[test]
    fn mixed_scales_never_overlap_and_convert_back() {
        // a 200 % monitor left of a 100 % one
        let l = Layout::new(
            &[
                output(1, (0, 0), (1920, 1080), (3840, 2160)),
                output(2, (1920, 0), (1920, 1080), (1920, 1080)),
            ],
            &[],
        );
        let m = l.monitors();
        assert!(m[0].rect.right() <= m[1].rect.x);
        assert_eq!((m[1].rect.w, m[1].rect.h), (1920.0, 1080.0));
        for id in [m[0].id, m[1].id] {
            let p = l.to_physical(id, 100.0, 200.0).unwrap_or_default();
            assert_eq!(l.at_point(p).map(|m| m.id), Some(id));
            assert_eq!(l.to_local(p), Some((id, 100.0, 200.0)));
        }
    }

    #[test]
    fn a_point_on_no_monitor_counts_for_the_nearest() {
        let l = Layout::new(&[output(1, (0, 0), (1920, 1080), (1920, 1080))], &[]);
        let p = Point::new(-10.0, 500.0);
        assert_eq!(l.at_point(p), None);
        let (id, x, y) = l.to_local(p).unwrap_or((MonitorId(0), 0.0, 0.0));
        assert!(close(
            l.to_physical(id, f64::from(x), f64::from(y))
                .unwrap_or_default(),
            p
        ));
    }

    #[test]
    fn a_monitor_is_known_by_its_connector() {
        // The published FNV-1a test values.
        assert_eq!(monitor_id("a", 7), MonitorId(0xaf63_dc4c_8601_ec8c));
        assert_eq!(monitor_id("foobar", 7), MonitorId(0x8594_4171_f739_67e8));
        assert_eq!(monitor_id("", 7), MonitorId(7));
        let id = |global| {
            let mut o = output(global, (0, 0), (1920, 1080), (1920, 1080));
            o.name = "DP-1".into();
            Layout::new(&[o], &[]).monitors()[0].id
        };
        assert_eq!(id(3), id(40));
    }

    #[test]
    fn a_turned_monitor_swaps_its_mode() {
        let mut o = output(1, (0, 0), (1080, 1920), (1920, 1080));
        o.rotated = true;
        let m = Layout::new(&[o], &[]).monitors();
        assert_eq!((m[0].rect.w, m[0].rect.h), (1080.0, 1920.0));
        assert_eq!(m[0].dpi_scale, DpiScale(1.0));
    }

    #[test]
    fn the_first_name_of_the_output_order_is_primary_and_listed_first() {
        let outputs = [
            output(1, (0, 0), (1920, 1080), (1920, 1080)),
            output(2, (1920, 0), (1920, 1080), (1920, 1080)),
        ];
        let order = ["gone".to_owned(), "DP-2".to_owned(), "DP-1".to_owned()];
        let m = Layout::new(&outputs, &order).monitors();
        let [first, second] = ["DP-1", "DP-2"].map(|name| monitor_id(name, 0));
        assert_eq!(m.iter().map(|m| m.id).collect::<Vec<_>>(), [second, first]);
        assert_eq!(
            m.iter().map(|m| m.primary).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(Layout::new(&outputs, &[]).monitors()[0].id, first);
        assert_eq!(Layout::new(&[], &order).monitors(), []);
    }
}
