//! The picture of haven (`assets/icon.svg` or `icon.png`, built into the program), drawn in any
//! size, and the tray icon made of it. Also the drawing of SVG and PNG files that haven-ui uses.

#[cfg(test)]
mod check;

use haven_api::TrayLevel;
use resvg::{tiny_skia as sk, usvg};
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapPaint, Transform};

include!(concat!(env!("OUT_DIR"), "/picture.rs"));

/// The picture, `size` pixels wide and high: RGBA rows from the top, the colour not multiplied
/// by the alpha. All transparent when the file cannot be drawn (the tests rule that out).
pub fn rgba(size: u32) -> Vec<u8> {
    draw(PICTURE, size).map_or_else(
        || vec![0; (size * size * 4) as usize],
        |picture| straight(&picture),
    )
}

/// The picture as the bytes of a PNG file, with `text` as a text chunk of that keyword.
pub fn png_file(size: u32, keyword: &str, text: &str) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.add_text_chunk(keyword.to_owned(), text.to_owned())?;
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba(size))?;
    writer.finish()?;
    Ok(out)
}

/// Whether `file` is a PNG with a text chunk of this keyword.
pub fn has_text(file: &[u8], keyword: &str) -> bool {
    png::Decoder::new(file).read_info().is_ok_and(|reader| {
        reader
            .info()
            .uncompressed_latin1_text
            .iter()
            .any(|chunk| chunk.keyword == keyword)
    })
}

/// The tray icon, in the form of [`rgba`]: the picture, with a small dot in the lower right
/// corner when something is wrong.
pub fn tray(level: TrayLevel, size: u32) -> Vec<u8> {
    let mut pixels = rgba(size);
    let dot = match level {
        TrayLevel::Ok => return pixels,
        TrayLevel::Degraded => [230u8, 170, 40],
        TrayLevel::Failed => [220, 60, 60],
    };
    // A dark rim keeps the dot apart from whatever the picture has there.
    let rim = (size as f32 / 24.0).max(1.0);
    let outer = size as f32 * 0.24;
    let centre = size as f32 - outer;
    for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as u32 % size, i as u32 / size);
        let d = (x as f32 + 0.5 - centre).hypot(y as f32 + 0.5 - centre);
        // One pixel wide soft edges.
        let cover = (outer + 0.5 - d).clamp(0.0, 1.0);
        if cover == 0.0 {
            continue;
        }
        let colour = (outer - rim + 0.5 - d).clamp(0.0, 1.0);
        let under = f32::from(pixel[3]) / 255.0 * (1.0 - cover);
        let alpha = cover + under;
        for (c, dot) in pixel[..3].iter_mut().zip(dot) {
            let ink = f32::from(dot) * colour + 10.0 * (1.0 - colour);
            *c = ((ink * cover + f32::from(*c) * under) / alpha).round() as u8;
        }
        pixel[3] = (alpha * 255.0).round() as u8;
    }
    pixels
}

/// Draws an SVG or PNG into a `size`x`size` premultiplied RGBA pixmap, fitted and centred.
pub fn rasterize(bytes: &[u8], size: u32) -> Option<Pixmap> {
    if size == 0 {
        return None;
    }
    if is_png(bytes) {
        fit(&decode_png(bytes)?, size)
    } else {
        raster_svg(bytes, size)
    }
}

/// [`rasterize`] for haven's own picture: a large PNG is brought down in halves first, or the
/// small sizes would be ragged.
fn draw(bytes: &[u8], size: u32) -> Option<Pixmap> {
    if size == 0 || !is_png(bytes) {
        return rasterize(bytes, size);
    }
    let mut picture = decode_png(bytes)?;
    while picture.width().min(picture.height()) >= size * 2 {
        picture = half(&picture)?;
    }
    fit(&picture, size)
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G'])
}

fn straight(picture: &Pixmap) -> Vec<u8> {
    picture
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

/// Each pixel the mean of two by two.
fn half(picture: &Pixmap) -> Option<Pixmap> {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let (w, h) = (width.div_ceil(2), height.div_ceil(2));
    let from = picture.data();
    let mut data = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (right, below) = ((2 * x + 1).min(width - 1), (2 * y + 1).min(height - 1));
            for c in 0..4 {
                let at = |x: usize, y: usize| u32::from(from[(y * width + x) * 4 + c]);
                let sum = at(2 * x, 2 * y) + at(right, 2 * y) + at(2 * x, below) + at(right, below);
                data.push(((sum + 2) / 4) as u8);
            }
        }
    }
    Pixmap::from_vec(data, IntSize::from_wh(w as u32, h as u32)?)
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
    Pixmap::from_vec(pm.take(), IntSize::from_wh(size, size)?)
}

/// The PNG at its own size, premultiplied.
fn decode_png(bytes: &[u8]) -> Option<Pixmap> {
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
    Pixmap::from_vec(rgba, IntSize::from_wh(w, h)?)
}

/// `picture` scaled into a `size` square, centred.
fn fit(picture: &Pixmap, size: u32) -> Option<Pixmap> {
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    let k = (size as f32 / w).min(size as f32 / h);
    let (dx, dy) = ((size as f32 - w * k) / 2.0, (size as f32 - h * k) / 2.0);
    let mut out = Pixmap::new(size, size)?;
    out.draw_pixmap(
        0,
        0,
        picture.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        },
        Transform::from_row(k, 0.0, 0.0, k, dx, dy),
        None,
    );
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const SIZES: [u32; 9] = [16, 22, 24, 32, 48, 64, 128, 256, 512];

    fn pixel(pixels: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * size + x) * 4) as usize;
        pixels[at..at + 4].try_into().unwrap()
    }

    /// A PNG of one colour.
    fn plain(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let data = [0, 200, 0, 255].repeat((width * height) as usize);
        writer.write_image_data(&data).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn the_picture_is_drawn_in_every_size_with_transparent_corners() {
        for size in SIZES {
            let pixels = rgba(size);
            assert_eq!(pixels.len(), (size * size * 4) as usize);
            for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                assert_eq!(pixel(&pixels, size, x, y)[3], 0, "corner at {size}");
            }
            assert_eq!(pixel(&pixels, size, size / 2, size / 2)[3], 255, "{size}");
        }
    }

    #[test]
    fn an_svg_that_is_not_square_is_centred_on_a_transparent_square() {
        let wide = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <rect width="20" height="10" fill="#00ff00"/></svg>"##;
        let pixels = straight(&draw(wide, 20).unwrap());
        assert_eq!(pixel(&pixels, 20, 10, 10), [0, 255, 0, 255]);
        assert_eq!(pixel(&pixels, 20, 10, 1)[3], 0);
        assert_eq!(pixel(&pixels, 20, 10, 18)[3], 0);
    }

    #[test]
    fn a_large_png_is_drawn_small() {
        for side in [512, 1000] {
            let pixels = straight(&draw(&plain(side, side), 16).unwrap());
            assert_eq!(pixel(&pixels, 16, 8, 8), [0, 200, 0, 255], "{side}");
        }
    }

    #[test]
    fn a_png_has_to_be_square_and_large_enough() {
        check::check_png(&plain(512, 512)).unwrap();
        for (width, height) in [(511, 511), (600, 512), (16, 16)] {
            let why = check::check_png(&plain(width, height)).unwrap_err();
            assert!(why.contains(&format!("{width} x {height}")), "{why}");
        }
        assert!(check::check_png(b"<svg/>").is_err());
        assert!(check::check_png(b"").is_err());
    }

    #[test]
    fn exactly_one_of_the_two_files_is_the_picture() {
        assert_eq!(check::choose(true, false), Ok("icon.svg"));
        assert_eq!(check::choose(false, true), Ok("icon.png"));
        assert!(check::choose(true, true).is_err());
        assert!(check::choose(false, false).is_err());
    }

    #[test]
    fn the_tray_icon_has_a_dot_only_when_something_is_wrong() {
        for size in [22, 32, 48, 64] {
            let plain = rgba(size);
            assert_eq!(tray(TrayLevel::Ok, size), plain);
            let centre = size - (size as f32 * 0.24) as u32 - 1;
            for (level, colour) in [
                (TrayLevel::Degraded, [230, 170, 40, 255]),
                (TrayLevel::Failed, [220, 60, 60, 255]),
            ] {
                let dotted = tray(level, size);
                assert_eq!(pixel(&dotted, size, centre, centre), colour, "{size}");
                // Nothing changes outside the lower right quarter.
                for y in 0..size / 2 {
                    for x in 0..size {
                        assert_eq!(pixel(&dotted, size, x, y), pixel(&plain, size, x, y));
                    }
                }
            }
        }
    }

    #[test]
    fn a_picture_file_carries_its_text_chunk() {
        let file = png_file(24, "Key", "value").unwrap();
        let reader = png::Decoder::new(file.as_slice()).read_info().unwrap();
        let info = reader.info();
        assert_eq!((info.width, info.height), (24, 24));
        assert_eq!(info.uncompressed_latin1_text[0].keyword, "Key");
        assert_eq!(info.uncompressed_latin1_text[0].text, "value");
        assert!(has_text(&file, "Key"));
        assert!(!has_text(&file, "Other"));
        assert!(!has_text(&plain(24, 24), "Key"));
        assert!(!has_text(b"not a picture", "Key"));
    }
}
