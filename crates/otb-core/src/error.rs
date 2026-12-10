use thiserror::Error;

/// Unified error type for core, storage, and localization operations.
#[derive(Debug, Error)]
pub enum OtbError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("data directory is not writable while C# OneTaskBar is running")]
    CSharpRunning,

    #[error("invalid or corrupted configuration file: {0}")]
    CorruptData(String),

    #[error("invalid path or identifier: {0}")]
    InvalidInput(String),

    #[error("Win32 error {code:#010x}: {context}")]
    Win32 { code: u32, context: String },
}

pub type Result<T> = std::result::Result<T, OtbError>;
