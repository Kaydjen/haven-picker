use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Config(#[from] haven_config::io::IoError),
    #[error("single-instance check failed: {0}")]
    Instance(String),
    #[error("cannot listen on `{name}`: {source}")]
    Listen {
        name: String,
        source: std::io::Error,
    },
    #[error("haven is not running ({0})")]
    NotRunning(String),
    #[error("communication with the running instance failed: {0}")]
    Ipc(String),
    #[error("cannot start the platform: {0}")]
    Platform(String),
    #[error("cannot start haven: {0}")]
    Start(String),
    #[error("cannot open log file {path}: {source}")]
    Log {
        path: PathBuf,
        source: std::io::Error,
    },
}
