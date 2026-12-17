//! Icons: a key from the view (`builtin:<name>`, a file path, a plugin icon id) is resolved to
//! bytes by an [`IconSource`], then rasterised once per DPI: SVG through resvg, PNG through the
//! `png` decoder. Rasterisation happens when a cache is built, never per frame.

use std::path::PathBuf;

use resvg::{tiny_skia as sk, usvg};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use crate::theme::Rgba;

/// Resolves an icon key to the bytes of an SVG or PNG file.
pub trait IconSource {
    fn load(&self, key: &str) -> Option<Vec<u8>>;
}

/// No icons at all.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoIcons;

impl IconSource for NoIcons {
    fn load(&self, _key: &str) -> Option<Vec<u8>> {
        None
    }
}

/// `builtin:<name>` from the embedded set; anything else is a file path (relative paths resolve
/// against `base` when given).
#[derive(Debug, Clone, Default)]
pub struct FsIcons {
    pub base: Option<PathBuf>,
}

impl IconSource for FsIcons {
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        if let Some(name) = key.strip_prefix("builtin:") {
            return builtin(name).map(|s| s.as_bytes().to_vec());
        }
        let p = PathBuf::from(key);
        let p = match (&self.base, p.is_relative()) {
            (Some(b), true) => b.join(p),
            _ => p,
        };
        std::fs::read(p).ok()
    }
}

fn svg(body: &str) -> String {
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' \
         stroke='#fff' stroke-width='1.9' stroke-linecap='round' stroke-linejoin='round'>{body}</svg>"
    )
}

/// The small embedded set (white strokes; tinted by the theme).
pub fn builtin(name: &str) -> Option<String> {
    let body = match name {
        "settings" => {
            "<circle cx='12' cy='12' r='3.2'/><path d='M12 2.8v3M12 18.2v3M2.8 12h3M18.2 12h3M5.5 5.5l2.1 2.1M16.4 16.4l2.1 2.1M18.5 5.5l-2.1 2.1M7.6 16.4l-2.1 2.1'/>"
        }
        "search" => "<circle cx='10.5' cy='10.5' r='6.2'/><path d='M15.2 15.2L21 21'/>",
        "back" => "<path d='M19 12H5M11 6l-6 6 6 6'/>",
        "reload" => "<path d='M20 11a8 8 0 1 0-2.3 6M20 4v7h-7'/>",
        "quit" => "<path d='M12 3v8M6.6 6.6a8 8 0 1 0 10.8 0'/>",
        "folder" => {
            "<path d='M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z'/>"
        }
        "terminal" => "<path d='M5 8l5 4-5 4M12 17h7'/>",
        "plus" => "<path d='M12 5v14M5 12h14'/>",
        "star" => {
            "<path d='M12 3.5l2.6 5.4 5.9.8-4.3 4.1 1 5.9L12 16.9l-5.2 2.8 1-5.9-4.3-4.1 5.9-.8z'/>"
        }
        "globe" => {
            "<circle cx='12' cy='12' r='9'/><path d='M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18'/>"
        }
        "clipboard" => {
            "<rect x='6' y='5' width='12' height='16' rx='2'/><path d='M9 5V3.5h6V5M9 11h6M9 15h6'/>"
        }
        "app" => "<rect x='4' y='4' width='16' height='16' rx='4.5'/><path d='M9 9.5h6M9 14.5h3.5'/>",
        "keyboard" => {
            "<rect x='3' y='6.5' width='18' height='11' rx='2'/><path d='M7 10.5h.01M11 10.5h.01M15 10.5h.01M8 14h8'/>"
        }
        "calc" => {
            "<rect x='5' y='3' width='14' height='18' rx='2'/><path d='M8.5 7.5h7M8.5 12h.01M12 12h.01M15.5 12h.01M8.5 16h.01M12 16h.01M15.5 16h.01'/>"
        }
        _ => return None,
    };
    Some(svg(body))
}

/// Draws an SVG or PNG into a `size`x`size` premultiplied RGBA pixmap, fitted and centred.
pub fn rasterize(bytes: &[u8], size: u32) -> Option<Pixmap> {
    if size == 0 {
        return None;
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        raster_png(bytes, size)
    } else {
        raster_svg(bytes, size)
    }
}

fn raster_svg(bytes: &[u8], size: u32) -> Option<Pixmap> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let s = tree.size();
    let k = (size as f32 / s.width()).min(size as f32 / s.height());
    let (dx, dy) = (
        (size as f32 - s.width() * k) / 2.0,
        (size as f32 - s.height() * k) / 2.0,
    );
    let mut pm = sk::Pixmap::new(size, size)?;
    resvg::render(
        &tree,
        sk::Transform::from_row(k, 0.0, 0.0, k, dx, dy),
        &mut pm.as_mut(),
    );
    Pixmap::from_vec(pm.take(), tiny_skia::IntSize::from_wh(size, size)?)
}

fn raster_png(bytes: &[u8], size: u32) -> Option<Pixmap> {
    let mut dec = png::Decoder::new(bytes);
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut rd = dec.read_info().ok()?;
    let mut buf = vec![0; rd.output_buffer_size()];
    let info = rd.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width, info.height);
    let n = (w * h) as usize;
    let mut rgba = Vec::with_capacity(n * 4);
    let px = &buf[..info.buffer_size()];
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(px),
        png::ColorType::Rgb => px
            .chunks_exact(3)
            .for_each(|c| rgba.extend_from_slice(&[c[0], c[1], c[2], 255])),
        png::ColorType::Grayscale => px
            .iter()
            .for_each(|&g| rgba.extend_from_slice(&[g, g, g, 255])),
        png::ColorType::GrayscaleAlpha => px
            .chunks_exact(2)
            .for_each(|c| rgba.extend_from_slice(&[c[0], c[0], c[0], c[1]])),
        png::ColorType::Indexed => return None,
    }
    for p in rgba.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
    let src = Pixmap::from_vec(rgba, tiny_skia::IntSize::from_wh(w, h)?)?;
    let k = (size as f32 / w as f32).min(size as f32 / h as f32);
    let (dx, dy) = (
        (size as f32 - w as f32 * k) / 2.0,
        (size as f32 - h as f32 * k) / 2.0,
    );
    let mut out = Pixmap::new(size, size)?;
    out.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        },
        Transform::from_row(k, 0.0, 0.0, k, dx, dy),
        None,
    );
    Some(out)
}

/// A builtin glyph drawn at 70 % of a `size` square tile and centred in it (the fallback of a
/// result row whose icon is missing).
pub fn fallback_tile(svg: &[u8], size: u32) -> Option<Pixmap> {
    let inner = (size * 7 / 10).max(1);
    let glyph = rasterize(svg, inner)?;
    let mut tile = Pixmap::new(size, size)?;
    let off = i32::try_from((size - inner) / 2).ok()?;
    tile.draw_pixmap(
        off,
        off,
        glyph.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Some(tile)
}


/// Mono style: keeps only the alpha of the icon and paints it in `col` (premultiplied result).
pub fn tint(pm: &mut Pixmap, col: Rgba) {
    for p in pm.data_mut().chunks_exact_mut(4) {
        let a = u32::from(p[3]) * u32::from(col.a) / 255;
        p[0] = (u32::from(col.r) * a / 255) as u8;
        p[1] = (u32::from(col.g) * a / 255) as u8;
        p[2] = (u32::from(col.b) * a / 255) as u8;
        p[3] = a as u8;
    }
}

/// Multiplies a premultiplied pixmap by `k` (0..=1).
pub fn fade(pm: &mut Pixmap, k: f32) {
    for b in pm.data_mut() {
        *b = (f32::from(*b) * k).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_svgs_render_with_ink() {
        for n in [
            "settings",
            "search",
            "back",
            "reload",
            "quit",
            "folder",
            "terminal",
            "plus",
            "star",
            "globe",
            "clipboard",
            "keyboard",
            "calc",
        ] {
            let s = builtin(n).expect(n);
            let pm = rasterize(s.as_bytes(), 32).expect(n);
            assert!(
                pm.data().chunks_exact(4).any(|p| p[3] > 128),
                "{n} is empty"
            );
        }
        assert!(builtin("nope").is_none());
    }

    #[test]
    fn png_roundtrip() {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().expect("header");
            w.write_image_data(&[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 0,
            ])
            .expect("data");
        }
        let pm = rasterize(&out, 8).expect("png");
        assert_eq!(pm.width(), 8);
        assert!(pm.data().chunks_exact(4).any(|p| p[3] == 255));
    }

    #[test]
    fn tint_keeps_alpha_only() {
        let mut pm = Pixmap::new(1, 1).expect("pm");
        pm.data_mut().copy_from_slice(&[255, 255, 255, 128]);
        tint(&mut pm, Rgba::rgb(255, 0, 0));
        assert_eq!(pm.data(), &[128, 0, 0, 128]);
    }

    #[test]
    fn fs_source_resolves_builtin() {
        assert!(FsIcons::default().load("builtin:search").is_some());
        assert!(FsIcons::default().load("builtin:zzz").is_none());
        assert!(NoIcons.load("x").is_none());
    }
}
