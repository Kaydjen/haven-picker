//! Cached wheel layers. A layer is a premultiplied BGRA bitmap with an integer origin relative
//! to the wheel centre, so the compositor only blits. Entries are keyed by
//! `(menu id, dpi, theme_rev, slot_rev)` and evicted least-recently-used under a byte cap.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use haven_api::MenuId;
use tiny_skia::Pixmap;

use crate::theme::Theme;
use crate::wheel::Geom;

/// 64 MB, across all menus.
pub const DEFAULT_CAP_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub menu: MenuId,
    pub dpi_bits: u32,
    pub theme_rev: u64,
    pub slot_rev: u64,
}

impl CacheKey {
    pub fn new(menu: &MenuId, dpi: f32, theme_rev: u64, slot_rev: u64) -> Self {
        Self {
            menu: menu.clone(),
            dpi_bits: dpi.to_bits(),
            theme_rev,
            slot_rev,
        }
    }
}

/// Integer rectangle, half-open: `x0..x1`, `y0..y1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn union(self, o: Self) -> Self {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        Self::new(
            self.x0.min(o.x0),
            self.y0.min(o.y0),
            self.x1.max(o.x1),
            self.y1.max(o.y1),
        )
    }

    pub fn intersect(self, o: Self) -> Self {
        Self::new(
            self.x0.max(o.x0),
            self.y0.max(o.y0),
            self.x1.min(o.x1),
            self.y1.min(o.y1),
        )
    }

    pub fn translate(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x0 + dx, self.y0 + dy, self.x1 + dx, self.y1 + dy)
    }

    pub fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            i64::from(self.x1 - self.x0) * i64::from(self.y1 - self.y0)
        }
    }

    pub fn to_api(self) -> haven_api::Rect {
        haven_api::Rect::new(
            self.x0 as f32,
            self.y0 as f32,
            (self.x1 - self.x0) as f32,
            (self.y1 - self.y0) as f32,
        )
    }
}

/// A premultiplied BGRA bitmap packed as little-endian `u32` (`A<<24 | R<<16 | G<<8 | B`),
/// positioned by `(x, y)` relative to the wheel centre. Only the part of each row that holds
/// non-zero pixels is stored (a ring or a sector fills a fraction of its bounding box).
#[derive(Debug, Clone)]
pub struct Layer {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// The stored pixels of all rows, one after the other.
    px: Vec<u32>,
    /// Per row: the `x` range (relative to the layer) holding every non-zero pixel; empty rows
    /// are `(0, 0)`. The compositor skips the rest.
    pub spans: Vec<(u32, u32)>,
    /// Per row: where its span starts inside `px`.
    offs: Vec<u32>,
}

impl Layer {
    /// `full` holds `w * h` pixels; the empty margins of every row are dropped.
    pub fn new(x: i32, y: i32, w: u32, h: u32, full: Vec<u32>) -> Self {
        let (mut spans, mut offs, mut px) = (Vec::new(), Vec::new(), Vec::new());
        if w != 0 {
            for row in full.chunks_exact(w as usize) {
                let first = row.iter().position(|&p| p != 0);
                let last = row.iter().rposition(|&p| p != 0);
                offs.push(px.len() as u32);
                match (first, last) {
                    (Some(a), Some(b)) => {
                        spans.push((a as u32, b as u32 + 1));
                        px.extend_from_slice(&row[a..=b]);
                    }
                    _ => spans.push((0, 0)),
                }
            }
        }
        px.shrink_to_fit();
        Self {
            x,
            y,
            w,
            h,
            px,
            spans,
            offs,
        }
    }

    /// The stored pixels of `row` from layer column `from` (inside its span) for `n` pixels.
    pub fn row_pixels(&self, row: usize, from: u32, n: usize) -> &[u32] {
        let start = self.offs[row] as usize + (from - self.spans[row].0) as usize;
        &self.px[start..start + n]
    }

    /// Takes a premultiplied RGBA pixmap, swaps it to BGRA.
    pub fn from_pixmap(pm: &Pixmap, x: i32, y: i32) -> Self {
        let px = pm
            .data()
            .chunks_exact(4)
            .map(|p| {
                u32::from(p[3]) << 24
                    | u32::from(p[0]) << 16
                    | u32::from(p[1]) << 8
                    | u32::from(p[2])
            })
            .collect();
        Self::new(x, y, pm.width(), pm.height(), px)
    }

    /// The pixel at layer column `x`, row `y`; 0 outside the layer.
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || y >= self.h as i32 {
            return 0;
        }
        let row = y as usize;
        let (a, b) = self.spans[row];
        let x = x as u32;
        if x < a || x >= b {
            return 0;
        }
        self.px[(self.offs[row] + x - a) as usize]
    }

    pub fn rect(&self) -> IRect {
        IRect::new(
            self.x,
            self.y,
            self.x + self.w as i32,
            self.y + self.h as i32,
        )
    }

    pub fn bytes(&self) -> usize {
        self.px.len() * 4 + self.spans.len() * 8 + self.offs.len() * 4
    }
}

#[derive(Debug)]
pub struct SlotLayers {
    pub normal: Layer,
    pub hot: Layer,
    /// Accent shape of the hot size, built on first flash.
    pub flash: OnceLock<Layer>,
    /// Union of every look, relative to the wheel centre.
    pub bounds: IRect,
    /// Unit vector of the slot's middle angle (`x` right, `y` down).
    pub dir: (f32, f32),
    /// Middle of the cell relative to the wheel centre: the lifted cell grows around it.
    pub pivot: (f32, f32),
}

/// Everything the compositor needs for one menu at one DPI.
#[derive(Debug)]
pub struct WheelLayers {
    pub theme: Theme,
    pub geom: Geom,
    pub scale: f32,
    pub ring: Layer,
    pub slots: Vec<SlotLayers>,
    pub hub: Layer,
    pub dot: Layer,
    /// Half-size of the square that holds every layer, physical pixels.
    pub extent: i32,
    pub bytes: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub builds: u64,
    pub hits: u64,
    pub evictions: u64,
}

struct Entry {
    layers: Arc<WheelLayers>,
    used: u64,
}

pub struct LayerCache {
    map: HashMap<CacheKey, Entry>,
    cap: usize,
    tick: u64,
    stats: CacheStats,
}

impl LayerCache {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            cap: cap_bytes,
            tick: 0,
            stats: CacheStats::default(),
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.map.len(),
            bytes: self.bytes(),
            ..self.stats
        }
    }

    fn bytes(&self) -> usize {
        self.map.values().map(|e| e.layers.bytes).sum()
    }

    pub fn contains(&self, key: &CacheKey) -> bool {
        self.map.contains_key(key)
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Returns the cached layers or builds them. Older revisions of the same wheel (same menu,
    /// DPI and wheel identity, the high half of `slot_rev`) and everything of an older theme
    /// revision are dropped at once (they can never be asked for again); wheels of other levels
    /// of the menu stay. Then the LRU cap is enforced, never evicting the entry just returned.
    pub fn get_or_build(
        &mut self,
        key: &CacheKey,
        build: impl FnOnce() -> WheelLayers,
    ) -> Arc<WheelLayers> {
        self.tick += 1;
        if let Some(e) = self.map.get_mut(key) {
            e.used = self.tick;
            self.stats.hits += 1;
            return e.layers.clone();
        }
        let stale: Vec<CacheKey> = self
            .map
            .keys()
            .filter(|k| {
                k.menu == key.menu
                    && k.dpi_bits == key.dpi_bits
                    && (k.theme_rev != key.theme_rev || k.slot_rev >> 32 == key.slot_rev >> 32)
            })
            .cloned()
            .collect();
        for k in stale {
            self.map.remove(&k);
        }
        let layers = Arc::new(build());
        self.stats.builds += 1;
        self.map.insert(
            key.clone(),
            Entry {
                layers: layers.clone(),
                used: self.tick,
            },
        );
        while self.bytes() > self.cap && self.map.len() > 1 {
            let victim = self
                .map
                .iter()
                .filter(|(k, _)| *k != key)
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone());
            match victim {
                Some(k) => {
                    self.map.remove(&k);
                    self.stats.evictions += 1;
                }
                None => break,
            }
        }
        layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wheel::Geom;

    fn dummy(bytes: usize) -> WheelLayers {
        let l = Layer::new(0, 0, 0, 0, Vec::new());
        WheelLayers {
            theme: Theme::default(),
            geom: Geom::default(),
            scale: 1.0,
            ring: l.clone(),
            slots: Vec::new(),
            hub: l.clone(),
            dot: l,
            extent: 0,
            bytes,
        }
    }

    fn key(m: &str, dpi: f32, t: u64, s: u64) -> CacheKey {
        CacheKey::new(&MenuId::new(m), dpi, t, s)
    }

    #[test]
    fn levels_of_one_menu_do_not_evict_each_other() {
        let mut c = LayerCache::new(1000);
        let (parent, child) = (key("a", 1.0, 1, 7 << 32), key("a", 1.0, 1, 9 << 32));
        c.get_or_build(&parent, || dummy(10));
        c.get_or_build(&child, || dummy(10));
        assert_eq!(c.stats().entries, 2);
        // a newer revision of the child replaces only the child's old one
        c.get_or_build(&key("a", 1.0, 1, (9 << 32) | 1), || dummy(10));
        assert_eq!(c.stats().entries, 2);
        assert!(c.contains(&parent));
        // a new theme revision drops them all
        c.get_or_build(&key("a", 1.0, 2, 7 << 32), || dummy(10));
        assert_eq!(c.stats().entries, 1);
    }

    #[test]
    fn layers_keep_only_the_used_part_of_each_row() {
        // 4 x 3 bitmap: row 0 empty, row 1 one pixel in the middle, row 2 two apart
        let mut px = vec![0u32; 12];
        px[5] = 7;
        px[8] = 1;
        px[10] = 2;
        let l = Layer::new(0, 0, 4, 3, px);
        assert_eq!(l.spans, vec![(0, 0), (1, 2), (0, 3)]);
        assert_eq!(l.row_pixels(1, 1, 1), &[7]);
        assert_eq!(l.row_pixels(2, 1, 2), &[0, 2]);
        assert_eq!(l.bytes(), (1 + 3) * 4 + 3 * 8 + 3 * 4);
    }

    #[test]
    fn hit_does_not_rebuild() {
        let mut c = LayerCache::new(1000);
        let k = key("a", 1.0, 1, 1);
        c.get_or_build(&k, || dummy(10));
        c.get_or_build(&k, || panic!("rebuilt"));
        assert_eq!(c.stats().builds, 1);
        assert_eq!(c.stats().hits, 1);
    }

    #[test]
    fn any_key_part_invalidates() {
        let mut c = LayerCache::new(1000);
        c.get_or_build(&key("a", 1.0, 1, 1), || dummy(10));
        c.get_or_build(&key("a", 2.25, 1, 1), || dummy(10));
        c.get_or_build(&key("a", 1.0, 2, 1), || dummy(10));
        c.get_or_build(&key("a", 1.0, 2, 2), || dummy(10));
        c.get_or_build(&key("b", 1.0, 2, 2), || dummy(10));
        assert_eq!(c.stats().builds, 5);
        // The older revisions of (a, 1.0) were dropped; (a, 2.25) and (b) stay.
        assert!(!c.contains(&key("a", 1.0, 1, 1)));
        assert!(!c.contains(&key("a", 1.0, 2, 1)));
        assert!(c.contains(&key("a", 1.0, 2, 2)));
        assert!(c.contains(&key("a", 2.25, 1, 1)));
        assert_eq!(c.stats().entries, 3);
    }

    #[test]
    fn lru_evicts_oldest_under_cap() {
        let mut c = LayerCache::new(100);
        c.get_or_build(&key("a", 1.0, 1, 1), || dummy(40));
        c.get_or_build(&key("b", 1.0, 1, 1), || dummy(40));
        // Touch a, so b is the oldest.
        c.get_or_build(&key("a", 1.0, 1, 1), || panic!());
        c.get_or_build(&key("c", 1.0, 1, 1), || dummy(40));
        assert!(c.contains(&key("a", 1.0, 1, 1)));
        assert!(!c.contains(&key("b", 1.0, 1, 1)));
        assert!(c.contains(&key("c", 1.0, 1, 1)));
        assert!(c.stats().bytes <= 100);
        assert_eq!(c.stats().evictions, 1);
    }

    #[test]
    fn oversized_entry_is_kept_alone() {
        let mut c = LayerCache::new(10);
        c.get_or_build(&key("a", 1.0, 1, 1), || dummy(50));
        assert_eq!(c.stats().entries, 1);
    }

    #[test]
    fn rect_math() {
        let a = IRect::new(0, 0, 10, 10);
        let b = IRect::new(5, 5, 20, 8);
        assert_eq!(a.union(b), IRect::new(0, 0, 20, 10));
        assert_eq!(a.intersect(b), IRect::new(5, 5, 10, 8));
        assert!(a.intersect(IRect::new(20, 20, 30, 30)).is_empty());
        assert_eq!(IRect::default().union(a), a);
    }
}
