//! File logging with a size cap and one rotation (`haven.log` -> `haven.log.1`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;

use crate::error::AppError;

pub const DEFAULT_MAX_BYTES: u64 = 1024 * 1024;

pub struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    file: Option<File>,
    size: u64,
}

impl RotatingFile {
    pub fn open(path: &Path, max_bytes: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path: path.to_owned(),
            max_bytes,
            file: Some(file),
            size,
        })
    }

    fn rotated_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(".1");
        PathBuf::from(name)
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close first: an open file cannot be renamed on Windows.
        self.file = None;
        let rotated = self.rotated_path();
        let _ = fs::remove_file(&rotated);
        fs::rename(&self.path, &rotated)?;
        self.file = Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?,
        );
        self.size = 0;
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.size > 0 && self.size + buf.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file is closed"))?;
        file.write_all(buf)?;
        self.size += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

/// Install the global subscriber writing to `path`. The level comes from `HAVEN_LOG` (default
/// `info`). Without a usable file the subscriber writes to stderr and the error is returned.
pub fn init(path: &Path, max_bytes: u64) -> Result<(), AppError> {
    let filter = EnvFilter::try_from_env("HAVEN_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    match RotatingFile::open(path, max_bytes) {
        Ok(file) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(Mutex::new(file))
                .try_init();
            Ok(())
        }
        Err(source) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(io::stderr)
                .try_init();
            Err(AppError::Log {
                path: path.to_owned(),
                source,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_once_when_the_cap_is_reached() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("logs").join("haven.log");
        let mut log = RotatingFile::open(&path, 100).unwrap();
        for i in 0..10 {
            log.write_all(format!("line {i:02} {}\n", "x".repeat(30)).as_bytes())
                .unwrap();
        }
        let current = fs::read_to_string(&path).unwrap();
        let old = fs::read_to_string(log.rotated_path()).unwrap();
        assert!(
            current.len() <= 100 && old.len() <= 100,
            "{} {}",
            current.len(),
            old.len()
        );
        assert!(current.contains("line 09"));
        assert!(!tmp.path().join("logs").join("haven.log.2").exists());
        // Only the newest two generations survive.
        assert!(!old.contains("line 00"));
    }

    #[test]
    fn appends_to_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("haven.log");
        RotatingFile::open(&path, 1000)
            .unwrap()
            .write_all(b"a\n")
            .unwrap();
        RotatingFile::open(&path, 1000)
            .unwrap()
            .write_all(b"b\n")
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\n");
    }
}
