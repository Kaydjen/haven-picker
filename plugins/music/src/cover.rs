//! The pictures of tracks. A small local PNG is passed on by its path; everything else (another
//! format, a large one, a web address, a `data:` address, raw bytes) is checked, made small and
//! written as PNG into a private folder of this process.

use std::fs;
use std::io::{Cursor, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use image::{ImageFormat, ImageReader, Limits};
use ureq::tls::TlsConfig;
#[cfg(windows)]
use ureq::tls::{RootCerts, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::Url;

use crate::engine::ArtId;
use crate::player::Art;

/// Largest picture taken, from any source.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// Time for the whole download, redirects too.
const TIME_LIMIT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 3;
const MAX_URL_BYTES: usize = 4096;
/// Largest picture decoded: width, height and memory.
const MAX_SIDE: u32 = 8192;
const MAX_DECODE_BYTES: u64 = 64 * 1024 * 1024;
/// A local PNG no larger than this is passed on as it is.
const PASS_SIDE: u32 = 1024;
/// Side of the pictures made here.
const SMALL_SIDE: u32 = 384;
/// The host takes paths up to this long.
const MAX_PATH_BYTES: usize = 1024;
/// Pictures kept, and their size together.
const CACHE_FILES: usize = 8;
const CACHE_BYTES: u64 = 4 * 1024 * 1024;
const FOLDER_PREFIX: &str = "haven-music-";

#[derive(Debug, Clone, PartialEq)]
pub enum Cover {
    /// A file that can be shown as it is.
    File(String),
    /// A small PNG to be stored.
    Png(Vec<u8>),
}

pub fn load(art: &Art) -> Result<Cover, String> {
    match art {
        Art::None => Err("there is none".to_owned()),
        Art::Bytes(bytes) => shrink(bytes),
        Art::Url(url) => {
            let scheme = url.split(':').next().unwrap_or_default().to_ascii_lowercase();
            match scheme.as_str() {
                "file" => local(url),
                "http" | "https" => shrink(&download(url)?),
                "data" => shrink(&data_url(url)?),
                _ => Err("an address of an unknown kind".to_owned()),
            }
        }
    }
}

/// The file a `file:` address names. Some players do not encode the path, so the text as it is
/// is tried too.
fn local_path(url: &str) -> Option<PathBuf> {
    let parsed = Url::parse(url).ok()?;
    // Another computer's file would be read over the network.
    if parsed.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") {
        return None;
    }
    let decoded = parsed.to_file_path().ok().filter(|p| p.is_file());
    decoded.or_else(|| {
        let raw = PathBuf::from(url.strip_prefix("file://")?);
        (raw.is_absolute() && raw.is_file()).then_some(raw)
    })
}

fn local(url: &str) -> Result<Cover, String> {
    let path = local_path(url).ok_or("no such local file")?;
    // Looked at before opening: opening a pipe would wait for its other end.
    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err("not a regular file of a fitting size".to_owned());
    }
    let bytes = read_limited(fs::File::open(&path).map_err(|e| e.to_string())?)?;
    let small_png = image::guess_format(&bytes).is_ok_and(|f| f == ImageFormat::Png)
        && ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png)
            .into_dimensions()
            .is_ok_and(|(w, h)| w <= PASS_SIDE && h <= PASS_SIDE);
    match path.to_str().filter(|p| p.len() <= MAX_PATH_BYTES) {
        Some(p) if small_png => Ok(Cover::File(p.to_owned())),
        _ => shrink(&bytes),
    }
}

fn read_limited(from: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    from.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("the picture is too large".to_owned());
    }
    Ok(bytes)
}

/// Decodes a PNG, JPEG, GIF or WebP within the limits and writes it small.
fn shrink(bytes: &[u8]) -> Result<Cover, String> {
    if bytes.len() > MAX_BYTES {
        return Err("the picture is too large".to_owned());
    }
    let mut reader =
        ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| format!("not a picture that can be read: {e}"))?;
    let small = if image.width() > SMALL_SIDE || image.height() > SMALL_SIDE {
        image.thumbnail(SMALL_SIDE, SMALL_SIDE)
    } else {
        image
    };
    let mut png = Cursor::new(Vec::new());
    small.to_rgba8().write_to(&mut png, ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(Cover::Png(png.into_inner()))
}

/// `data:image/...[;base64],...`
fn data_url(url: &str) -> Result<Vec<u8>, String> {
    let rest = url.get(5..).ok_or("an empty data address")?;
    let (head, body) = rest.split_once(',').ok_or("a data address without data")?;
    if !head.to_ascii_lowercase().starts_with("image/") {
        return Err("not a picture".to_owned());
    }
    // Base64 is 4 characters for 3 bytes; percent encoding up to 3 for 1.
    if body.len() > MAX_BYTES * 3 {
        return Err("the picture is too large".to_owned());
    }
    let decoded: Vec<u8> = percent_encoding::percent_decode_str(body).collect();
    if !head.to_ascii_lowercase().ends_with(";base64") {
        return Ok(decoded);
    }
    let text: Vec<u8> = decoded.into_iter().filter(|b| !b.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| e.to_string())
}

/// Whether an address is one of the open internet (not this computer or a local network).
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let seg = v6.segments();
            // Addresses that carry an IPv4 one: NAT64 and 6to4.
            let carried = |high: u16, low: u16| {
                Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))
            };
            if seg[0] == 0x64 && seg[1] == 0xff9b {
                return seg[2..6] == [0; 4] && is_public_v4(carried(seg[6], seg[7]));
            }
            if seg[0] == 0x2002 {
                return is_public_v4(carried(seg[1], seg[2]));
            }
            // Only the global unicast range, without the documentation one.
            (seg[0] & 0xe000) == 0x2000
                && !(seg[0] == 0x2001 && seg[1] == 0x0db8)
                && v6 != Ipv6Addr::LOCALHOST
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    !(a == 0
        || a >= 224
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 192 && b == 0))
}

/// Looks names up as usual and, once an address of the open internet was used, refuses to go on
/// to a local one. The addresses checked are the ones connected to.
#[derive(Debug)]
struct Guard {
    inner: DefaultResolver,
    public_seen: Arc<AtomicBool>,
}

impl Resolver for Guard {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.inner.resolve(uri, config, timeout)?;
        check_hop(found.iter().map(std::net::SocketAddr::ip), &self.public_seen)
            .map_err(|()| ureq::Error::Other("redirected to a local address".into()))?;
        Ok(found)
    }
}

fn check_hop(ips: impl Iterator<Item = IpAddr> + Clone, public_seen: &AtomicBool) -> Result<(), ()> {
    if public_seen.load(Ordering::SeqCst) && !ips.clone().all(is_public) {
        return Err(());
    }
    if ips.clone().any(is_public) {
        public_seen.store(true, Ordering::SeqCst);
    }
    Ok(())
}

/// Certificates are checked against the list that comes with the program.
#[cfg(target_os = "linux")]
// `ring` is marked deprecated for lacking post-quantum key exchange; the other provider needs
// more build tools and is much larger, and only public pictures are fetched.
#[allow(deprecated)]
fn tls() -> TlsConfig {
    TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

/// The system's own TLS and its list of certificates.
#[cfg(windows)]
fn tls() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

/// GET of the address the player gave: no cookies, no referrer, no proxy, nothing of the user.
fn download(address: &str) -> Result<Vec<u8>, String> {
    if address.len() > MAX_URL_BYTES {
        return Err("the address is too long".to_owned());
    }
    let mut url = Url::parse(address).map_err(|e| e.to_string())?;
    let config = ureq::config::Config::builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .proxy(None)
        .user_agent("Mozilla/5.0")
        .max_idle_connections(0)
        .tls_config(tls())
        .build();
    let guard = Guard {
        inner: DefaultResolver::default(),
        public_seen: Arc::new(AtomicBool::new(false)),
    };
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), guard);
    let end = Instant::now() + TIME_LIMIT;
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("only http and https addresses are followed".to_owned());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("an address with a password".to_owned());
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the download took too long".to_owned());
        }
        let response = agent
            .get(url.as_str())
            .header("Accept", "image/*")
            .config()
            .timeout_global(Some(left))
            .build()
            .call()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let header = |name: &str| {
            response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
        };
        if status.is_redirection() {
            let to = header("location").ok_or("a redirect without an address")?;
            url = url.join(&to).map_err(|e| e.to_string())?;
            continue;
        }
        if status.as_u16() != 200 {
            return Err(format!("the server answered {status}"));
        }
        if !header("content-type").is_some_and(|t| t.to_ascii_lowercase().starts_with("image/")) {
            return Err("the server did not send a picture".to_owned());
        }
        if header("content-length")
            .and_then(|l| l.parse::<u64>().ok())
            .is_some_and(|l| l > MAX_BYTES as u64)
        {
            return Err("the picture is too large".to_owned());
        }
        return read_limited(response.into_body().into_reader());
    }
    Err("too many redirects".to_owned())
}

/// The private folder of the pictures, removed when dropped.
pub struct Cache {
    dir: Option<PathBuf>,
    files: Vec<(ArtId, PathBuf, u64)>,
}

impl Cache {
    /// The user's runtime folder if there is one, else the temporary folder.
    pub fn base_dir() -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Makes the folder under `base` and removes the ones left by processes that are gone.
    pub fn create(base: &Path) -> Cache {
        remove_left_overs(base);
        let dir = base.join(format!("{FOLDER_PREFIX}{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails if someone else's folder or link is in the way: then there are no pictures
        // other than the local ones.
        let dir = builder.create(&dir).is_ok().then_some(dir);
        Cache { dir, files: Vec::new() }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Returns the path to show and the pictures dropped to make room.
    pub fn store(&mut self, id: ArtId, cover: Cover) -> (Option<String>, Vec<ArtId>) {
        let png = match cover {
            Cover::File(path) => return (Some(path), Vec::new()),
            Cover::Png(png) => png,
        };
        let Some(dir) = &self.dir else {
            return (None, Vec::new());
        };
        let path = dir.join(format!("{id:016x}.png"));
        if fs::write(&path, &png).is_err() {
            return (None, Vec::new());
        }
        self.files.retain(|f| f.0 != id);
        self.files.push((id, path.clone(), png.len() as u64));
        let mut gone = Vec::new();
        while self.files.len() > 1
            && (self.files.len() > CACHE_FILES
                || self.files.iter().map(|f| f.2).sum::<u64>() > CACHE_BYTES)
        {
            let (old, file, _) = self.files.remove(0);
            let _ = fs::remove_file(file);
            gone.push(old);
        }
        (path.to_str().map(str::to_owned), gone)
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn remove_left_overs(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(FOLDER_PREFIX))
            .and_then(|n| n.parse::<u32>().ok());
        if pid.is_some_and(|pid| !process_alive(pid)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    crate::smtc::process_alive(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_special_addresses_are_not_public() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.31.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1",
            "0.0.0.0", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "fd00::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "64:ff9b::a00:1", "2002:c0a8:101::1",
        ] {
            assert!(!is_public(ip.parse().expect(ip)), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "172.32.0.1", "2606:4700::1111"] {
            assert!(is_public(ip.parse().expect(ip)), "{ip}");
        }
    }

    #[test]
    fn a_public_server_cannot_send_to_a_local_one() {
        let ip = |s: &str| std::iter::once(s.parse::<IpAddr>().expect(s));
        let seen = AtomicBool::new(false);
        // The address of the player may be local, and go on to another local one.
        assert!(check_hop(ip("127.0.0.1"), &seen).is_ok());
        assert!(check_hop(ip("192.168.0.2"), &seen).is_ok());
        assert!(check_hop(ip("1.1.1.1"), &seen).is_ok());
        assert!(check_hop(ip("1.0.0.1"), &seen).is_ok());
        assert!(check_hop(ip("127.0.0.1"), &seen).is_err());
        assert!(check_hop(ip("169.254.169.254"), &seen).is_err());
    }

    #[test]
    fn data_addresses_are_read_within_the_limits() {
        assert_eq!(data_url("data:image/png;base64,aGVs\nbG8%3D"), Ok(b"hello".to_vec()));
        assert_eq!(data_url("data:image/svg+xml,a%20b"), Ok(b"a b".to_vec()));
        assert!(data_url("data:text/html;base64,aGVsbG8=").is_err());
        assert!(data_url("data:image/png").is_err());
        let huge = format!("data:image/png;base64,{}", "A".repeat(MAX_BYTES * 2));
        assert!(load(&Art::Url(huge.into())).is_err());
    }

    #[test]
    fn the_folder_keeps_a_few_pictures_and_goes_away() {
        let base = tempfile::tempdir().expect("tempdir");
        let left = base.path().join(format!("{FOLDER_PREFIX}4294967295"));
        fs::create_dir(&left).expect("left over");
        let mut cache = Cache::create(base.path());
        assert!(!left.exists());
        let dir = cache.dir().expect("folder").to_owned();
        let mut gone = Vec::new();
        for id in 0..20 {
            gone.extend(cache.store(id, Cover::Png(vec![0; 10])).1);
        }
        assert_eq!(gone, (0..12).collect::<Vec<_>>());
        assert_eq!(fs::read_dir(&dir).expect("list").count(), CACHE_FILES);
        drop(cache);
        assert!(!dir.exists());
    }
}
