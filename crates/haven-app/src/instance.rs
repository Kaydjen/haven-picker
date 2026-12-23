//! Single-instance detection and the names shared by the lock and the pipe.

use crate::error::AppError;

/// Identity of one running instance: per user, optionally suffixed (tests, side-by-side runs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceId(String);

impl InstanceId {
    pub fn new(suffix: Option<&str>) -> Self {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".into());
        let mut id = format!("haven-{}", sanitize(&user));
        if let Some(s) = suffix.filter(|s| !s.is_empty()) {
            id.push('-');
            id.push_str(&sanitize(s));
        }
        Self(id)
    }

    /// Name of the local socket (a named pipe `\\.\pipe\<name>` on Windows).
    pub fn pipe_name(&self) -> &str {
        &self.0
    }

    /// Name of the lock object.
    pub fn lock_name(&self) -> String {
        format!("Local\\{}", self.0)
    }
}

pub(crate) fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A held claim on being the only instance. Released on drop.
pub trait InstanceLock: Sized {
    /// `Ok(None)` when another instance holds the lock.
    fn acquire(id: &InstanceId) -> Result<Option<Self>, AppError>;
}

#[cfg(target_os = "windows")]
impl InstanceLock for haven_platform_win::NamedMutex {
    fn acquire(id: &InstanceId) -> Result<Option<Self>, AppError> {
        haven_platform_win::NamedMutex::acquire(&id.lock_name())
            .map_err(|e| AppError::Instance(e.to_string()))
    }
}

/// Lock used by the platform build: a named mutex on Windows.
#[cfg(target_os = "windows")]
pub type PlatformLock = haven_platform_win::NamedMutex;

/// Where the files of running instances are.
#[cfg(not(target_os = "windows"))]
pub(crate) fn runtime_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
}

/// Elsewhere a locked file in the user's runtime directory. The system drops the lock when the
/// process ends in any way; the file itself stays, so that no two starts lock different files.
#[cfg(not(target_os = "windows"))]
#[derive(Debug)]
pub struct PlatformLock(#[allow(dead_code)] std::fs::File);

#[cfg(not(target_os = "windows"))]
impl InstanceLock for PlatformLock {
    fn acquire(id: &InstanceId) -> Result<Option<Self>, AppError> {
        Self::acquire_file(&format!("{}.lock", id.pipe_name()))
    }
}

#[cfg(not(target_os = "windows"))]
impl PlatformLock {
    /// A lock on the file `name` in the runtime directory.
    pub(crate) fn acquire_file(name: &str) -> Result<Option<Self>, AppError> {
        use rustix::fs::{FlockOperation, flock};

        let path = runtime_dir().join(name);
        let failed = |e: std::io::Error| AppError::Instance(format!("{}: {e}", path.display()));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(failed)?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Self(file))),
            Err(e) if e == rustix::io::Errno::WOULDBLOCK => Ok(None),
            Err(e) => Err(failed(e.into())),
        }
    }
}
