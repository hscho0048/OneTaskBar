use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

const DEFAULT_MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
static LOG_INIT: OnceLock<()> = OnceLock::new();

/// Size-bounded rotating log writer (`native.log` + `native.log.1`) replacing the old unbounded C++ file append.
#[derive(Clone)]
pub struct RotatingLogWriter {
    inner: Arc<Mutex<LogState>>,
}

struct LogState {
    path: PathBuf,
    backup_path: PathBuf,
    max_bytes: u64,
    current_bytes: u64,
    file: Option<File>,
}

impl RotatingLogWriter {
    pub fn new(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut backup_os = path.as_os_str().to_os_string();
        backup_os.push(".1");
        let backup_path = PathBuf::from(backup_os);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let current_bytes = file.metadata()?.len();
        Ok(Self {
            inner: Arc::new(Mutex::new(LogState {
                path,
                backup_path,
                max_bytes: max_bytes.max(1024),
                current_bytes,
                file: Some(file),
            })),
        })
    }

    fn write_bytes(&self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.inner.lock();
        if state.current_bytes + buf.len() as u64 > state.max_bytes {
            state.rotate()?;
        }
        if state.file.is_none() {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&state.path)?;
            state.current_bytes = file.metadata()?.len();
            state.file = Some(file);
        }
        if let Some(file) = state.file.as_mut() {
            file.write_all(buf)?;
            state.current_bytes += buf.len() as u64;
        }
        Ok(buf.len())
    }
}

impl LogState {
    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        if self.backup_path.exists() {
            let _ = fs::remove_file(&self.backup_path);
        }
        if self.path.exists() {
            fs::rename(&self.path, &self.backup_path)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        self.current_bytes = 0;
        self.file = Some(file);
        Ok(())
    }
}

pub struct RotatingGuard<'a>(&'a RotatingLogWriter);

impl Write for RotatingGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_bytes(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut state = self.0.inner.lock();
        if let Some(file) = state.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingGuard(self)
    }
}

/// Initialize global `tracing` subscriber writing to `log_path` with a 2 MiB rotation cap.
/// Safe to call multiple times; subsequent calls return immediately without opening the file.
pub fn init_logging(log_path: impl AsRef<Path>) -> io::Result<()> {
    if LOG_INIT.get().is_some() {
        return Ok(());
    }
    let path = log_path.as_ref().to_path_buf();
    let writer = RotatingLogWriter::new(&path, DEFAULT_MAX_LOG_BYTES)?;
    LOG_INIT.get_or_init(|| {
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_target(true)
            .with_writer(writer)
            .try_init();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_when_exceeding_max_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("native.log");
        let writer = RotatingLogWriter::new(&log_path, 1024).unwrap();
        let chunk = vec![b'a'; 600];
        writer.write_bytes(&chunk).unwrap();
        writer.write_bytes(&chunk).unwrap();
        let backup = dir.path().join("native.log.1");
        assert!(backup.exists(), "backup log should exist after rotation");
        assert!(fs::metadata(&log_path).unwrap().len() <= 1024);
    }

    #[test]
    fn init_logging_returns_early_without_opening_file_after_init() {
        let dir = tempfile::tempdir().unwrap();
        let first_log = dir.path().join("first.log");
        init_logging(&first_log).unwrap();

        // Use an existing regular file as parent so `create_dir_all` / `open` would fail if reached.
        let blocker = dir.path().join("regular_file");
        fs::write(&blocker, b"x").unwrap();
        let impossible_log = blocker.join("nested.log");
        assert!(init_logging(&impossible_log).is_ok());
    }
}
