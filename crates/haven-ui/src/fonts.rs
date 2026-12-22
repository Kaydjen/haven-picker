//! Fonts for the wheel labels (fontdue). The caller provides font bytes through [`FontSource`];
//! [`DirFontSource`] reads files from a directory the caller names, usually
//! [`system_fonts_dir`].

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use fontdue::{Font, FontSettings};
use tiny_skia::Pixmap;

use crate::theme::Rgba;

/// The family of the default theme.
pub const DEFAULT_FAMILY: &str = "Segoe UI";

/// The families haven draws with, in order of preference, each with its symbol fallbacks.
const SYSTEM_FAMILIES: [(&str, &[&str]); 2] = [
    (DEFAULT_FAMILY, &["Segoe UI Symbol"]),
    ("Noto Sans", &["Noto Sans Symbols", "Noto Sans Symbols 2"]),
];

/// The directory with the fonts of [`Fonts::load_system`].
#[cfg(windows)]
pub fn system_fonts_dir() -> PathBuf {
    let root = std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map_or_else(|| PathBuf::from("C:/Windows"), PathBuf::from);
    root.join("Fonts")
}

/// The directory with the fonts of [`Fonts::load_system`]: where the distributions put Noto.
#[cfg(not(windows))]
pub fn system_fonts_dir() -> PathBuf {
    let known = [
        "/usr/share/fonts/noto",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/google-noto",
    ];
    let found = known.iter().map(Path::new).find(|d| d.join("NotoSans-Regular.ttf").is_file());
    found.unwrap_or(Path::new(known[0])).to_owned()
}

/// Where font bytes come from.
pub trait FontSource {
    /// Bytes of a TrueType/OpenType file of `family` (regular or bold), `None` if unknown.
    fn font_bytes(&self, family: &str, bold: bool) -> Option<Vec<u8>>;
}

/// Reads `<dir>/<file>` with a small family-to-file table plus caller additions.
#[derive(Debug, Clone)]
pub struct DirFontSource {
    dir: PathBuf,
    files: HashMap<String, (String, Option<String>)>,
}

impl DirFontSource {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let mut files = HashMap::new();
        files.insert(
            "segoe ui".to_owned(),
            ("segoeui.ttf".to_owned(), Some("segoeuib.ttf".to_owned())),
        );
        files.insert(
            "segoe ui symbol".to_owned(),
            ("seguisym.ttf".to_owned(), None),
        );
        files.insert(
            "segoe ui emoji".to_owned(),
            ("seguiemj.ttf".to_owned(), None),
        );
        files.insert(
            "noto sans".to_owned(),
            (
                "NotoSans-Regular.ttf".to_owned(),
                Some("NotoSans-Bold.ttf".to_owned()),
            ),
        );
        files.insert(
            "noto sans symbols".to_owned(),
            ("NotoSansSymbols-Regular.ttf".to_owned(), None),
        );
        files.insert(
            "noto sans symbols 2".to_owned(),
            ("NotoSansSymbols2-Regular.ttf".to_owned(), None),
        );
        Self {
            dir: dir.into(),
            files,
        }
    }

    /// Maps a family name to file names inside the directory.
    pub fn with_family(mut self, family: &str, regular: &str, bold: Option<&str>) -> Self {
        self.files.insert(
            family.to_lowercase(),
            (regular.to_owned(), bold.map(str::to_owned)),
        );
        self
    }
}

impl FontSource for DirFontSource {
    fn font_bytes(&self, family: &str, bold: bool) -> Option<Vec<u8>> {
        let (reg, bld) = self.files.get(&family.to_lowercase())?;
        let name = if bold {
            bld.as_ref().unwrap_or(reg)
        } else {
            reg
        };
        std::fs::read(self.dir.join(name)).ok()
    }
}

/// A source made of byte buffers (tests, embedded fonts).
#[derive(Debug, Clone, Default)]
pub struct MemFontSource {
    fonts: HashMap<(String, bool), Vec<u8>>,
}

impl MemFontSource {
    pub fn with(mut self, family: &str, bold: bool, bytes: Vec<u8>) -> Self {
        self.fonts.insert((family.to_lowercase(), bold), bytes);
        self
    }
}

impl FontSource for MemFontSource {
    fn font_bytes(&self, family: &str, bold: bool) -> Option<Vec<u8>> {
        let k = family.to_lowercase();
        self.fonts
            .get(&(k.clone(), bold))
            .or_else(|| self.fonts.get(&(k, false)))
            .cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontError(pub String);

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "font: {}", self.0)
    }
}

impl std::error::Error for FontError {}

/// A font parsed on demand and dropped by [`Fonts::release_idle`]: a parsed font costs 5 to 15
/// times its file in memory, and the bold face and the symbol fallback are needed only while
/// layers are built (or when a glyph is missing).
struct Lazy {
    bytes: Arc<Vec<u8>>,
    slot: Mutex<Option<Arc<Font>>>,
}

impl Lazy {
    fn new(bytes: Arc<Vec<u8>>) -> Self {
        Self {
            bytes,
            slot: Mutex::new(None),
        }
    }

    fn get(&self) -> Option<Arc<Font>> {
        let mut g = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if g.is_none() {
            *g = parse(&self.bytes).ok().map(Arc::new);
        }
        g.clone()
    }

    fn release(&self) {
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn loaded(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

enum Primary {
    Resident(Arc<Font>),
    /// The bold face, and the regular one to draw with if the bold bytes do not parse.
    Lazy(Lazy, Arc<Font>),
}

struct Chain {
    primary: Primary,
    fallbacks: Vec<Arc<Lazy>>,
}

impl Chain {
    fn primary(&self) -> Arc<Font> {
        match &self.primary {
            Primary::Resident(f) => Arc::clone(f),
            Primary::Lazy(l, regular) => l.get().unwrap_or_else(|| Arc::clone(regular)),
        }
    }
}

/// Regular and bold chains (primary family first, then fallbacks for missing glyphs).
pub struct Fonts {
    regular: Chain,
    bold: Chain,
    /// Bytes of the primary family, for the panel (Slint registers its own copy).
    primary_regular: Arc<Vec<u8>>,
    primary_bold: Arc<Vec<u8>>,
    family: String,
}

impl fmt::Debug for Fonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fonts")
            .field("family", &self.family)
            .finish_non_exhaustive()
    }
}

fn parse(bytes: &[u8]) -> Result<Font, FontError> {
    // Substitution tables (ligatures, shaping) are not used by the plain left-to-right drawing
    // here and cost a third of the parsed font's memory.
    let settings = FontSettings {
        load_substitutions: false,
        ..FontSettings::default()
    };
    Font::from_bytes(bytes, settings).map_err(|e| FontError(e.to_owned()))
}

impl Fonts {
    /// Loads the first of the families haven draws with that `dir` has.
    pub fn load_system(dir: &Path) -> Result<Self, FontError> {
        let src = DirFontSource::new(dir);
        let mut missing = Vec::new();
        for (family, fallbacks) in SYSTEM_FAMILIES {
            match Self::load(&src, family, fallbacks) {
                Ok(fonts) => return Ok(fonts),
                Err(e) => missing.push(e.0),
            }
        }
        Err(FontError(format!("{} in {}", missing.join(", "), dir.display())))
    }

    /// Loads `family` plus `fallbacks` from the source. A missing bold file reuses the regular.
    pub fn load(src: &dyn FontSource, family: &str, fallbacks: &[&str]) -> Result<Self, FontError> {
        let reg = src
            .font_bytes(family, false)
            .ok_or_else(|| FontError(format!("no font '{family}'")))?;
        let bld = src.font_bytes(family, true).unwrap_or_else(|| reg.clone());
        let fallbacks: Vec<Arc<Lazy>> = fallbacks
            .iter()
            .filter_map(|fb| src.font_bytes(fb, false))
            .map(|bytes| Arc::new(Lazy::new(Arc::new(bytes))))
            .collect();
        let (reg, bld) = (Arc::new(reg), Arc::new(bld));
        let regular_font = Arc::new(parse(&reg)?);
        let regular = Chain {
            primary: Primary::Resident(Arc::clone(&regular_font)),
            fallbacks: fallbacks.clone(),
        };
        let bold = Chain {
            primary: Primary::Lazy(Lazy::new(Arc::clone(&bld)), regular_font),
            fallbacks,
        };
        Ok(Self {
            regular,
            bold,
            primary_regular: reg,
            primary_bold: bld,
            family: family.to_owned(),
        })
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn primary_bytes(&self, bold: bool) -> Arc<Vec<u8>> {
        if bold {
            self.primary_bold.clone()
        } else {
            self.primary_regular.clone()
        }
    }

    fn chain(&self, bold: bool) -> &Chain {
        if bold { &self.bold } else { &self.regular }
    }

    /// The font that draws `c` (the primary one when no font has the glyph).
    fn face(&self, c: char, bold: bool) -> Arc<Font> {
        let chain = self.chain(bold);
        let primary = chain.primary();
        if primary.lookup_glyph_index(c) != 0 {
            return primary;
        }
        chain
            .fallbacks
            .iter()
            .filter_map(|f| f.get())
            .find(|f| f.lookup_glyph_index(c) != 0)
            .unwrap_or(primary)
    }

    /// Drops the parsed bold face and fallbacks (they are parsed again when needed). Call when
    /// the layers are built and nothing asks for them for a while.
    pub fn release_idle(&self) {
        if let Primary::Lazy(l, _) = &self.bold.primary {
            l.release();
        }
        for f in &self.regular.fallbacks {
            f.release();
        }
    }

    /// Whether something that [`Self::release_idle`] would drop is parsed now.
    pub fn has_idle_to_release(&self) -> bool {
        let bold = matches!(&self.bold.primary, Primary::Lazy(l, _) if l.loaded());
        bold || self.regular.fallbacks.iter().any(|f| f.loaded())
    }

    pub fn advance(&self, c: char, px: f32, bold: bool) -> f32 {
        self.face(c, bold).metrics(c, px).advance_width
    }

    pub fn measure(&self, text: &str, px: f32, bold: bool) -> f32 {
        text.chars().map(|c| self.advance(c, px, bold)).sum()
    }

    /// Cuts `text` to fit `max_w` and appends an ellipsis when it was cut.
    pub fn ellipsize(&self, text: &str, px: f32, bold: bool, max_w: f32) -> String {
        if self.measure(text, px, bold) <= max_w {
            return text.to_owned();
        }
        let dots = self.advance('\u{2026}', px, bold);
        let mut out = String::new();
        let mut w = dots;
        for c in text.chars() {
            let a = self.advance(c, px, bold);
            if w + a > max_w {
                break;
            }
            w += a;
            out.push(c);
        }
        out.push('\u{2026}');
        out
    }

    /// Distance from the baseline up to the visual centre of lower-case text.
    pub fn centre_shift(&self, px: f32, bold: bool) -> f32 {
        self.chain(bold)
            .primary()
            .horizontal_line_metrics(px)
            .map_or(px * 0.35, |m| f32::midpoint(m.ascent, m.descent))
    }

    /// Draws `text` centred horizontally on `cx`, vertically centred on `cy`, into the
    /// premultiplied RGBA pixmap.
    pub fn draw_centred(
        &self,
        pm: &mut Pixmap,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        bold: bool,
        col: Rgba,
    ) {
        let w = self.measure(text, px, bold);
        let base = cy + self.centre_shift(px, bold);
        self.draw(pm, text, cx - w / 2.0, base, px, bold, col);
    }

    /// Draws `text` with its baseline at `base`, starting at `x`.
    pub fn draw(
        &self,
        pm: &mut Pixmap,
        text: &str,
        x: f32,
        base: f32,
        px: f32,
        bold: bool,
        col: Rgba,
    ) {
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        let ca = f32::from(col.a) / 255.0;
        let mut pen = x;
        for c in text.chars() {
            let face = self.face(c, bold);
            let (m, bitmap) = face.rasterize(c, px);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (base - m.height as f32 - m.ymin as f32).round() as i32;
            for yy in 0..m.height as i32 {
                for xx in 0..m.width as i32 {
                    let (dx, dy) = (gx + xx, gy + yy);
                    if dx < 0 || dy < 0 || dx >= pw || dy >= ph {
                        continue;
                    }
                    let cov = f32::from(bitmap[(yy as usize) * m.width + xx as usize]) / 255.0 * ca;
                    if cov <= 0.0 {
                        continue;
                    }
                    let o = ((dy * pw + dx) * 4) as usize;
                    let inv = 1.0 - cov;
                    let blend =
                        |s: u8, d: u8| (f32::from(s) * cov + f32::from(d) * inv).round() as u8;
                    data[o] = blend(col.r, data[o]);
                    data[o + 1] = blend(col.g, data[o + 1]);
                    data[o + 2] = blend(col.b, data[o + 2]);
                    data[o + 3] = (255.0 * cov + f32::from(data[o + 3]) * inv).round() as u8;
                }
            }
            pen += m.advance_width;
        }
    }

    /// Draws `text` with its baseline at `base`, starting at `x`, clipped strictly to `clip`,
    /// into a premultiplied BGRA pixel buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_clipped_bgra(
        &self,
        buf: &mut haven_api::PixelBuffer<'_>,
        clip: haven_api::Rect,
        text: &str,
        x: f32,
        base: f32,
        px: f32,
        bold: bool,
        col: Rgba,
    ) {
        let cx0 = clip.x.floor().max(0.0) as i32;
        let cy0 = clip.y.floor().max(0.0) as i32;
        let cx1 = clip.right().ceil().min(buf.width as f32) as i32;
        let cy1 = clip.bottom().ceil().min(buf.height as f32) as i32;
        if cx0 >= cx1 || cy0 >= cy1 || col.a == 0 {
            return;
        }
        let ca = f32::from(col.a) / 255.0;
        let mut pen = x;
        for c in text.chars() {
            let face = self.face(c, bold);
            let (m, bitmap) = face.rasterize(c, px);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (base - m.height as f32 - m.ymin as f32).round() as i32;
            let gw = m.width as i32;
            let gh = m.height as i32;
            if gx + gw > cx0 && gx < cx1 && gy + gh > cy0 && gy < cy1 {
                let y_start = (cy0 - gy).max(0);
                let y_end = (cy1 - gy).min(gh);
                let x_start = (cx0 - gx).max(0);
                let x_end = (cx1 - gx).min(gw);
                for yy in y_start..y_end {
                    let dy = (gy + yy) as usize;
                    let row = &mut buf.data[dy * buf.stride..];
                    let bm_row = (yy as usize) * m.width;
                    for xx in x_start..x_end {
                        let cov = f32::from(bitmap[bm_row + xx as usize]) / 255.0 * ca;
                        if cov <= 0.0 {
                            continue;
                        }
                        let o = (gx + xx) as usize * 4;
                        let inv = 1.0 - cov;
                        let blend =
                            |s: u8, d: u8| (f32::from(s) * cov + f32::from(d) * inv).round() as u8;
                        row[o] = blend(col.b, row[o]);
                        row[o + 1] = blend(col.g, row[o + 1]);
                        row[o + 2] = blend(col.r, row[o + 2]);
                        row[o + 3] = (255.0 * cov + f32::from(row[o + 3]) * inv).round() as u8;
                    }
                }
            }
            pen += m.advance_width;
        }
    }
}
