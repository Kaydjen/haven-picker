//! Cover pictures of the music player: read and decoded on their own thread, within fixed limits,
//! with the last few kept by track. Anything that cannot be read is simply "no cover".

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use base64::Engine;
use haven_api::PlayerImage;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// Longest side of a picture that is decoded at all.
pub const MAX_SIDE: u32 = 4096;
/// Largest encoded picture.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Side a decoded cover is kept at (larger ones are averaged down).
const KEEP_SIDE: u32 = 320;
/// Covers remembered.
const CACHE_LEN: usize = 4;

/// A square cover, premultiplied RGBA.
#[derive(Debug)]
pub struct Cover {
    pub side: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum CoverState {
    Pending,
    Missing,
    Ready(Arc<Cover>),
}

#[derive(PartialEq, Eq, Clone)]
struct Key {
    track: String,
    image: u64,
}

impl Key {
    fn new(track: &str, image: &PlayerImage) -> Self {
        let mut h = DefaultHasher::new();
        match image {
            PlayerImage::File(p) => (0u8, p).hash(&mut h),
            PlayerImage::Base64(b) => (1u8, b).hash(&mut h),
        }
        Self {
            track: track.to_owned(),
            image: h.finish(),
        }
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    cache: Mutex<VecDeque<(Key, CoverState)>>,
    done: Condvar,
    waker: Mutex<Option<Waker>>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<(Key, CoverState)>> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The decoding thread and what it has decoded. The thread starts with the first request.
#[derive(Default)]
pub struct CoverStore {
    shared: Arc<Shared>,
    jobs: Option<Sender<(Key, PlayerImage)>>,
}

impl CoverStore {
    /// `waker` is called from the decoding thread whenever a cover is finished.
    pub fn set_waker(&mut self, waker: Waker) {
        *self.shared.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// The cover of `track`, asking for it if it is not known. Never blocks on a file.
    pub fn get(&mut self, track: &str, image: Option<&PlayerImage>) -> CoverState {
        let Some(image) = image else {
            return CoverState::Missing;
        };
        let key = Key::new(track, image);
        {
            let mut cache = self.shared.lock();
            if let Some((_, state)) = cache.iter().find(|(k, _)| *k == key) {
                return state.clone();
            }
            if cache.len() >= CACHE_LEN {
                cache.pop_front();
            }
            cache.push_back((key.clone(), CoverState::Pending));
        }
        let jobs = self.jobs.get_or_insert_with(|| spawn(Arc::clone(&self.shared)));
        if jobs.send((key.clone(), image.clone())).is_err() {
            finish(&self.shared, &key, CoverState::Missing);
            return CoverState::Missing;
        }
        CoverState::Pending
    }

    /// Blocks until nothing is pending (offscreen rendering and tests).
    pub fn wait(&self) {
        let mut cache = self.shared.lock();
        while cache.iter().any(|(_, s)| matches!(s, CoverState::Pending)) {
            cache = self
                .shared
                .done
                .wait(cache)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn finish(shared: &Shared, key: &Key, state: CoverState) {
    if let Some(e) = shared.lock().iter_mut().find(|(k, _)| k == key) {
        e.1 = state;
    }
    shared.done.notify_all();
}

fn spawn(shared: Arc<Shared>) -> Sender<(Key, PlayerImage)> {
    let (tx, rx) = channel::<(Key, PlayerImage)>();
    // When the thread cannot be started the receiver is dropped and `send` fails.
    let _ = std::thread::Builder::new()
        .name("haven-cover".into())
        .spawn(move || {
            while let Ok((key, image)) = rx.recv() {
                let cover = std::panic::catch_unwind(|| load(&image)).ok().flatten();
                let state = cover.map_or(CoverState::Missing, |c| CoverState::Ready(Arc::new(c)));
                finish(&shared, &key, state);
                let waker = shared.waker.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(w) = waker {
                    w();
                }
            }
        });
    tx
}

/// Reads and decodes a cover; `None` for anything outside the limits or broken.
pub fn load(image: &PlayerImage) -> Option<Cover> {
    let bytes = match image {
        PlayerImage::File(path) => read_file(Path::new(path))?,
        PlayerImage::Base64(text) => {
            if text.len() > MAX_BYTES / 3 * 4 + 4 {
                return None;
            }
            base64::engine::general_purpose::STANDARD
                .decode(text.trim())
                .ok()?
        }
    };
    decode(&bytes)
}

/// The bytes of a plain regular file. A pipe or a device is refused without waiting on it, and
/// so is a network path (opening one would log in to another machine).
fn read_file(path: &Path) -> Option<Vec<u8>> {
    let text = path.to_string_lossy();
    if !path.is_absolute() || text.starts_with(r"\\") || text.starts_with("//") {
        return None;
    }
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let mut out = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= MAX_BYTES).then_some(out)
}

fn within(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE
}

/// PNG, JPEG or WebP, told apart by the first bytes.
pub fn decode(bytes: &[u8]) -> Option<Cover> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let (w, h, channels, pixels) = if bytes.starts_with(b"\x89PNG") {
        decode_png(bytes)?
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        decode_jpeg(bytes)?
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        decode_webp(bytes)?
    } else {
        return None;
    };
    square(w, h, channels, &pixels)
}

type Raw = (u32, u32, usize, Vec<u8>);

fn decode_png(bytes: &[u8]) -> Option<Raw> {
    let limits = png::Limits {
        bytes: 128 * 1024 * 1024,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let header = decoder.read_header_info().ok()?;
    if !within(header.width, header.height) {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    let mut out = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut out).ok()?;
    let channels = info.color_type.samples();
    out.truncate(info.buffer_size());
    Some((info.width, info.height, channels, out))
}

fn decode_jpeg(bytes: &[u8]) -> Option<Raw> {
    let options = DecoderOptions::default()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if !within(w, h) {
        return None;
    }
    let out = decoder.decode().ok()?;
    (out.len() == w as usize * h as usize * 3).then_some((w, h, 3, out))
}

fn decode_webp(bytes: &[u8]) -> Option<Raw> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    if !within(w, h) {
        return None;
    }
    decoder.set_memory_limit(128 * 1024 * 1024);
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    let mut out = vec![0; decoder.output_buffer_size()?];
    decoder.read_image(&mut out).ok()?;
    Some((w, h, channels, out))
}

/// The centre square of the picture as premultiplied RGBA, at most [`KEEP_SIDE`] wide.
fn square(w: u32, h: u32, channels: usize, pixels: &[u8]) -> Option<Cover> {
    if pixels.len() < w as usize * h as usize * channels {
        return None;
    }
    let side = w.min(h);
    let (left, top) = ((w - side) / 2, (h - side) / 2);
    let mut rgba = Vec::with_capacity(side as usize * side as usize * 4);
    for y in top..top + side {
        let start = (y as usize * w as usize + left as usize) * channels;
        for p in pixels[start..start + side as usize * channels].chunks_exact(channels) {
            let [r, g, b, a] = match *p {
                [v] => [v, v, v, 255],
                [v, a] => [v, v, v, a],
                [r, g, b] => [r, g, b, 255],
                [r, g, b, a] => [r, g, b, a],
                _ => return None,
            };
            let k = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
            rgba.extend_from_slice(&[k(r), k(g), k(b), a]);
        }
    }
    Some(if side > KEEP_SIDE {
        Cover {
            side: KEEP_SIDE,
            rgba: resample(&rgba, side, KEEP_SIDE),
        }
    } else {
        Cover { side, rgba }
    })
}

/// A square premultiplied RGBA picture resized from `from` to `to` pixels a side: averaged over
/// the covered area when it gets smaller, bilinear when it grows.
pub fn resample(src: &[u8], from: u32, to: u32) -> Vec<u8> {
    let (from, to) = (from as usize, to as usize);
    let k = from as f32 / to as f32;
    // per destination index: the first source index and the weight of each one from there on
    let taps: Vec<(usize, Vec<f32>)> = (0..to)
        .map(|i| {
            if k > 1.0 {
                let (a, b) = (i as f32 * k, ((i + 1) as f32 * k).min(from as f32));
                let first = a.floor() as usize;
                let weights = (first..(b.ceil() as usize).min(from))
                    .map(|j| ((j + 1) as f32).min(b) - (j as f32).max(a))
                    .collect();
                (first, weights)
            } else {
                let u = ((i as f32 + 0.5) * k - 0.5).clamp(0.0, (from - 1) as f32);
                let first = u.floor() as usize;
                let f = u - u.floor();
                if first + 1 < from {
                    (first, vec![1.0 - f, f])
                } else {
                    (first, vec![1.0])
                }
            }
        })
        .collect();
    let mut out = vec![0u8; to * to * 4];
    for (y, (y0, wy)) in taps.iter().enumerate() {
        for (x, (x0, wx)) in taps.iter().enumerate() {
            let (mut sum, mut total) = ([0.0f32; 4], 0.0);
            for (j, a) in wy.iter().enumerate() {
                for (i, b) in wx.iter().enumerate() {
                    let p = ((y0 + j) * from + x0 + i) * 4;
                    let w = a * b;
                    total += w;
                    for c in 0..4 {
                        sum[c] += f32::from(src[p + c]) * w;
                    }
                }
            }
            for c in 0..4 {
                out[(y * to + x) * 4 + c] = (sum[c] / total + 0.5) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            let mut wr = e.write_header().expect("header");
            wr.write_image_data(&vec![200; (w * h * 3) as usize]).expect("data");
        }
        out
    }

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("haven-cover-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).expect("write");
        p
    }

    fn file(p: &Path) -> PlayerImage {
        PlayerImage::File(p.to_string_lossy().into_owned())
    }

    #[test]
    fn a_wide_picture_is_cropped_and_kept_small() {
        let c = decode(&png_bytes(900, 600)).expect("decodes");
        assert_eq!(c.side, KEEP_SIDE);
        assert_eq!(c.rgba.len(), (KEEP_SIDE * KEEP_SIDE * 4) as usize);
        assert_eq!(&c.rgba[..4], &[200, 200, 200, 255]);
    }

    #[test]
    fn a_file_and_base64_give_the_same_cover() {
        let bytes = png_bytes(8, 8);
        let p = temp("ok.png", &bytes);
        let a = load(&file(&p)).expect("file");
        let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let b = load(&PlayerImage::Base64(text)).expect("base64");
        assert_eq!(a.rgba, b.rgba);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn too_many_pixels_or_bytes_or_broken_data_give_no_cover() {
        assert!(decode(&png_bytes(MAX_SIDE + 1, 1)).is_none());
        assert!(decode(&png_bytes(1, MAX_SIDE + 1)).is_none());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_none());
        assert!(decode(b"not a picture").is_none());
        let whole = png_bytes(64, 64);
        assert!(decode(&whole[..whole.len() / 2]).is_none());
        assert!(decode(&[0xff, 0xd8, 0xff, 0x00, 0x01]).is_none());
        assert!(decode(b"RIFF\x04\0\0\0WEBP").is_none());
        let big = temp("big.png", &vec![0; MAX_BYTES + 1]);
        assert!(load(&file(&big)).is_none());
        let _ = std::fs::remove_file(big);
        assert!(load(&PlayerImage::Base64("!!!".into())).is_none());
        assert!(load(&PlayerImage::File("relative.png".into())).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_or_a_device_is_refused_without_waiting() {
        let p = std::env::temp_dir().join(format!("haven-cover-{}-fifo", std::process::id()));
        let made = std::process::Command::new("mkfifo").arg(&p).status();
        assert!(made.is_ok_and(|s| s.success()));
        assert!(load(&file(&p)).is_none());
        assert!(load(&PlayerImage::File("/dev/zero".into())).is_none());
        assert!(load(&file(&std::env::temp_dir())).is_none());
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn the_store_answers_at_once_and_wakes_the_caller() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let woken = Arc::new(AtomicUsize::new(0));
        let mut store = CoverStore::default();
        let w = Arc::clone(&woken);
        store.set_waker(Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        }));
        let p = temp("store.png", &png_bytes(4, 4));
        assert!(matches!(store.get("t", None), CoverState::Missing));
        assert!(matches!(store.get("t", Some(&file(&p))), CoverState::Pending));
        store.wait();
        assert!(matches!(store.get("t", Some(&file(&p))), CoverState::Ready(_)));
        for i in 0..CACHE_LEN + 2 {
            store.get(&format!("other{i}"), Some(&file(&p)));
        }
        store.wait();
        assert!(store.shared.lock().len() <= CACHE_LEN);
        let _ = std::fs::remove_file(p);
    }
}
