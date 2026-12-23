//! Icons: found in the icon theme as the specification says, drawn as 32 px PNG files. Unlike the
//! Windows shell, nothing here keeps memory afterwards, so the plugin does it itself.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use resvg::{tiny_skia as sk, usvg};

use super::Dirs;
use super::desktop::Group;

const SIZE: u32 = 32;
/// A larger file is no icon.
const MAX_FILE: u64 = 4 * 1024 * 1024;
const EXTENSIONS: [&str; 3] = ["png", "svg", "svgz"];

pub struct Finder {
    /// Folders that hold the themes, and loose icons.
    bases: Vec<PathBuf>,
    pixmaps: Vec<PathBuf>,
    /// The folders of the theme and of what it inherits, the best size of each theme first.
    themed: Vec<PathBuf>,
}

/// How well a folder of a theme fits [`SIZE`]: smaller is better, and a larger picture scaled
/// down beats a smaller one scaled up.
fn fit(g: &Group) -> Option<(u8, u32)> {
    let number = |key: &str| g.get(key).and_then(|v| v.parse::<u32>().ok());
    let size = number("Size")?;
    if number("Scale").is_some_and(|s| s != 1) {
        return None;
    }
    let (min, max) = match g.get("Type").as_deref() {
        Some("Scalable") => (
            number("MinSize").unwrap_or(size),
            number("MaxSize").unwrap_or(size),
        ),
        Some("Fixed") => (size, size),
        _ => {
            let t = number("Threshold").unwrap_or(2);
            (size.saturating_sub(t), size + t)
        }
    };
    Some(if (min..=max).contains(&SIZE) {
        (0, size.abs_diff(SIZE))
    } else if min > SIZE {
        (1, min - SIZE)
    } else {
        (2, SIZE - max.min(SIZE))
    })
}

impl Finder {
    /// Reads the current theme of KDE, then `breeze` and `hicolor`.
    pub fn new(dirs: &Dirs) -> Self {
        let mut bases = vec![dirs.home.join(".icons")];
        bases.extend(dirs.data().map(|d| d.join("icons")));
        let pixmaps = dirs.data().map(|d| d.join("pixmaps")).collect();

        let mut queue: VecDeque<String> = dirs.kde_setting("Icons", "Theme").into_iter().collect();
        let mut seen: Vec<String> = Vec::new();
        let mut themed = Vec::new();
        let mut last = ["breeze", "hicolor"].into_iter();
        while let Some(theme) = queue.pop_front().or_else(|| last.next().map(str::to_owned)) {
            if seen.contains(&theme) {
                continue;
            }
            seen.push(theme.clone());
            let Some(text) = bases
                .iter()
                .find_map(|b| std::fs::read_to_string(b.join(&theme).join("index.theme")).ok())
            else {
                continue;
            };
            let groups = Group::parse_all(&text);
            let Some(main) = groups.get("Icon Theme") else {
                continue;
            };
            let comma = |key: &str| -> Vec<String> {
                let value = main.get(key).unwrap_or_default();
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            // `hicolor` comes last whatever names it.
            queue.extend(comma("Inherits").into_iter().filter(|t| t != "hicolor"));
            let mut folders: Vec<((u8, u32), String)> = comma("Directories")
                .into_iter()
                .filter_map(|d| Some((fit(groups.get(&d)?)?, d)))
                .collect();
            folders.sort_by_key(|(fit, _)| *fit);
            for (_, folder) in folders {
                themed.extend(
                    bases
                        .iter()
                        .map(|b| b.join(&theme).join(&folder))
                        .filter(|p| p.is_dir()),
                );
            }
        }
        Self {
            bases,
            pixmaps,
            themed,
        }
    }

    /// The file for the `Icon` key of an entry: a path, or a name in the theme.
    pub fn find(&self, icon: &str) -> Option<PathBuf> {
        if icon.starts_with('/') {
            return Some(PathBuf::from(icon)).filter(|p| p.is_file());
        }
        // Some entries name the file instead of the icon.
        let name = [".png", ".svg", ".svgz", ".xpm"]
            .iter()
            .find_map(|x| icon.strip_suffix(x))
            .unwrap_or(icon);
        self.themed
            .iter()
            .chain(&self.bases)
            .chain(&self.pixmaps)
            .find_map(|dir| {
                EXTENSIONS
                    .iter()
                    .map(|x| dir.join(format!("{name}.{x}")))
                    .find(|p| p.is_file())
            })
    }
}

/// Writes `source` (SVG or PNG) as a PNG to `dest`; false when it cannot be drawn.
pub fn draw(source: &Path, dest: &Path) -> bool {
    if source.metadata().map_or(true, |m| m.len() > MAX_FILE) {
        return false;
    }
    let Ok(bytes) = std::fs::read(source) else {
        return false;
    };
    // A broken file must not end the scan.
    let pixels = std::panic::catch_unwind(|| {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            from_png(&bytes)
        } else {
            from_svg(&bytes)
        }
    });
    let Ok(Some(map)) = pixels else { return false };
    if map.pixels().iter().all(|p| p.alpha() == 0) {
        return false;
    }
    write_png(dest, &map).is_ok()
}

/// Where a `w` x `h` picture goes: fitted and centred.
fn place(w: f32, h: f32) -> sk::Transform {
    let size = SIZE as f32;
    let k = (size / w).min(size / h);
    sk::Transform::from_row(k, 0.0, 0.0, k, (size - w * k) / 2.0, (size - h * k) / 2.0)
}

fn from_svg(bytes: &[u8]) -> Option<sk::Pixmap> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let mut map = sk::Pixmap::new(SIZE, SIZE)?;
    let size = tree.size();
    resvg::render(&tree, place(size.width(), size.height()), &mut map.as_mut());
    Some(map)
}

fn from_png(bytes: &[u8]) -> Option<sk::Pixmap> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width > 2048 || height > 2048 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let mut source = sk::Pixmap::new(width, height)?;
    let channels = info.color_type.samples();
    for (out, px) in source
        .pixels_mut()
        .iter_mut()
        .zip(buf[..info.buffer_size()].chunks_exact(channels))
    {
        let rgba = match *px {
            [grey] => [grey, grey, grey, 255],
            [grey, alpha] => [grey, grey, grey, alpha],
            [red, green, blue] => [red, green, blue, 255],
            [red, green, blue, alpha] => [red, green, blue, alpha],
            _ => return None,
        };
        *out = sk::ColorU8::from_rgba(rgba[0], rgba[1], rgba[2], rgba[3]).premultiply();
    }
    // Halve a large picture first: one step of scaling would skip most of its pixels.
    while source.width() >= SIZE * 2 && source.height() >= SIZE * 2 {
        let mut half = sk::Pixmap::new(source.width() / 2, source.height() / 2)?;
        let paint = sk::PixmapPaint {
            quality: sk::FilterQuality::Bilinear,
            ..Default::default()
        };
        let scale = sk::Transform::from_scale(0.5, 0.5);
        half.draw_pixmap(0, 0, source.as_ref(), &paint, scale, None);
        source = half;
    }
    let mut map = sk::Pixmap::new(SIZE, SIZE)?;
    let paint = sk::PixmapPaint {
        quality: sk::FilterQuality::Bicubic,
        ..Default::default()
    };
    let at = place(source.width() as f32, source.height() as f32);
    map.draw_pixmap(0, 0, source.as_ref(), &paint, at, None);
    Some(map)
}

fn write_png(dest: &Path, map: &sk::Pixmap) -> Result<(), Box<dyn std::error::Error>> {
    let rgba: Vec<u8> = map
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, map.width(), map.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba)?;
    writer.finish()?;
    crate::cache::write_atomic(dest, &bytes)?;
    Ok(())
}
