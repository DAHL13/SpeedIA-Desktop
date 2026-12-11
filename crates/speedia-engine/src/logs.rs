//! Rotating file logger and bounded in-memory log buffer for `llama-server` stdout/stderr.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default maximum log file size before rotation (5 MiB).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Default number of rotated backup files (`llama-server.log.1` .. `.3`).
pub const DEFAULT_MAX_ROTATED_FILES: usize = 3;

/// Default in-memory ring buffer capacity for UI streaming.
pub const DEFAULT_LOG_BUFFER_CAPACITY: usize = 2000;

/// Maximum bytes retained per single captured stdout/stderr line (64 KiB).
pub const MAX_LOG_LINE_BYTES: usize = 64 * 1024;

/// Source stream for a captured log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
    System,
}

impl LogStream {
    fn tag(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::System => "system",
        }
    }
}

/// Single captured engine log line with monotonic sequence ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp_unix_ms: u64,
    pub stream: LogStream,
    pub line: String,
}

/// Paginated snapshot of buffered engine logs plus active log file location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSnapshot {
    pub lines: Vec<LogEntry>,
    pub next_seq: u64,
    pub log_file_path: PathBuf,
}

type LogListener = Arc<dyn Fn(&LogEntry) + Send + Sync>;

struct Inner {
    log_path: PathBuf,
    writer: Option<BufWriter<File>>,
    current_size: u64,
    max_file_bytes: u64,
    max_rotated_files: usize,
    buffer: VecDeque<LogEntry>,
    buffer_capacity: usize,
    next_seq: u64,
    listener: Option<LogListener>,
}

/// Thread-safe rotating file + ring-buffer log store for the inference engine.
#[derive(Clone)]
pub struct EngineLogStore {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for EngineLogStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineLogStore").finish()
    }
}

impl EngineLogStore {
    /// Creates a new log store writing to `log_path` with default rotation limits.
    pub fn new(log_path: PathBuf) -> Self {
        Self::with_limits(
            log_path,
            DEFAULT_MAX_LOG_BYTES,
            DEFAULT_MAX_ROTATED_FILES,
            DEFAULT_LOG_BUFFER_CAPACITY,
        )
    }

    /// Creates a new log store with explicit file rotation and buffer limits.
    pub fn with_limits(
        log_path: PathBuf,
        max_file_bytes: u64,
        max_rotated_files: usize,
        buffer_capacity: usize,
    ) -> Self {
        let current_size = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                log_path,
                writer: None,
                current_size,
                max_file_bytes: max_file_bytes.max(128),
                max_rotated_files,
                buffer: VecDeque::with_capacity(buffer_capacity.min(256)),
                buffer_capacity: buffer_capacity.max(16),
                next_seq: 1,
                listener: None,
            })),
        }
    }

    /// Registers a callback invoked for each newly appended log line.
    pub fn set_listener(&self, listener: LogListener) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.listener = Some(listener);
        }
    }

    /// Returns the active log file path.
    pub fn log_file_path(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.log_path.clone())
            .unwrap_or_default()
    }

    /// Appends a single log line to both the in-memory ring buffer and rotating log file.
    pub fn append(&self, stream: LogStream, line: impl Into<String>) {
        let line = line.into();
        let ts_ms = now_unix_ms();

        let (entry, listener) = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let seq = guard.next_seq;
            guard.next_seq += 1;

            let entry = LogEntry {
                seq,
                timestamp_unix_ms: ts_ms,
                stream,
                line,
            };

            if guard.buffer.len() >= guard.buffer_capacity {
                guard.buffer.pop_front();
            }
            guard.buffer.push_back(entry.clone());

            write_entry_to_file(&mut guard, &entry);
            (entry, guard.listener.clone())
        };

        if let Some(cb) = listener {
            cb(&entry);
        }
    }

    /// Reads buffered log entries with `seq >= since_seq` (up to `limit` entries).
    pub fn read_since(&self, since_seq: Option<u64>, limit: usize) -> LogSnapshot {
        let Ok(guard) = self.inner.lock() else {
            return LogSnapshot {
                lines: Vec::new(),
                next_seq: 1,
                log_file_path: PathBuf::new(),
            };
        };

        let min_seq = since_seq.unwrap_or(0);
        let matching: Vec<LogEntry> = guard
            .buffer
            .iter()
            .filter(|e| e.seq >= min_seq)
            .cloned()
            .collect();

        let lines = if limit > 0 && matching.len() > limit {
            matching[matching.len() - limit..].to_vec()
        } else {
            matching
        };

        LogSnapshot {
            lines,
            next_seq: guard.next_seq,
            log_file_path: guard.log_path.clone(),
        }
    }

    /// Returns the sequence number that will be assigned to the next appended log entry.
    pub fn next_seq(&self) -> u64 {
        self.inner.lock().map(|g| g.next_seq).unwrap_or(1)
    }

    /// Clears the in-memory ring buffer (preserving on-disk log files).
    pub fn clear_buffer(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.buffer.clear();
        }
    }
}

/// Join handles for the stdout/stderr pipe reader threads of a spawned engine process.
#[derive(Debug, Default)]
pub struct PipeReaderHandles {
    stdout: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
}

impl PipeReaderHandles {
    /// Waits up to `timeout` for active stdout/stderr reader threads to drain to EOF and exit.
    ///
    /// Returns `true` if all active reader threads finished before `timeout`, or `false` if any
    /// pipe remained open past the deadline.
    pub fn join_with_timeout(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let out_done = join_handle_until(&mut self.stdout, deadline);
        let err_done = join_handle_until(&mut self.stderr, deadline);
        out_done && err_done
    }
}

fn join_handle_until(slot: &mut Option<JoinHandle<()>>, deadline: Instant) -> bool {
    let Some(handle) = slot.as_ref() else {
        return true;
    };
    while !handle.is_finished() {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let step = (deadline - now).min(Duration::from_millis(5));
        std::thread::sleep(step);
    }
    if let Some(handle) = slot.take() {
        let _ = handle.join();
    }
    true
}

/// Spawns two daemon reader threads draining `stdout` and `stderr` pipes into `store`,
/// returning join handles so callers can wait for pipe flushing after process exit.
pub fn spawn_pipe_readers(
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    store: EngineLogStore,
) -> PipeReaderHandles {
    let stdout_handle = stdout.map(|out| {
        let store_out = store.clone();
        std::thread::spawn(move || {
            drain_pipe_to_logs(out, LogStream::Stdout, &store_out, MAX_LOG_LINE_BYTES);
        })
    });

    let stderr_handle = stderr.map(|err| {
        let store_err = store;
        std::thread::spawn(move || {
            drain_pipe_to_logs(err, LogStream::Stderr, &store_err, MAX_LOG_LINE_BYTES);
        })
    });

    PipeReaderHandles {
        stdout: stdout_handle,
        stderr: stderr_handle,
    }
}

/// Drains raw bytes from `reader` line-by-line into `store` until EOF, surviving invalid UTF-8
/// via lossy conversion and capping retained bytes per line to `max_line_bytes` without closing
/// the pipe prematurely.
pub(crate) fn drain_pipe_to_logs<R: std::io::Read>(
    reader: R,
    stream: LogStream,
    store: &EngineLogStore,
    max_line_bytes: usize,
) {
    let mut reader = BufReader::new(reader);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut truncated = false;

    loop {
        let available = match reader.fill_buf() {
            Ok([]) => break,
            Ok(buf) => buf,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let slice = &available[..nl_pos];
            if !truncated {
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                if slice.len() > remaining {
                    line_buf.extend_from_slice(&slice[..remaining]);
                    truncated = true;
                } else {
                    line_buf.extend_from_slice(slice);
                }
            }
            reader.consume(nl_pos + 1);
            emit_log_line(store, stream, &mut line_buf, truncated);
            truncated = false;
        } else {
            let len = available.len();
            if !truncated {
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                if len > remaining {
                    line_buf.extend_from_slice(&available[..remaining]);
                    truncated = true;
                } else {
                    line_buf.extend_from_slice(available);
                }
            }
            reader.consume(len);
        }
    }

    if !line_buf.is_empty() || truncated {
        emit_log_line(store, stream, &mut line_buf, truncated);
    }
}

fn emit_log_line(
    store: &EngineLogStore,
    stream: LogStream,
    line_buf: &mut Vec<u8>,
    truncated: bool,
) {
    while matches!(line_buf.last(), Some(b'\r' | b'\n')) {
        line_buf.pop();
    }
    let mut text = String::from_utf8_lossy(line_buf).into_owned();
    if truncated {
        text.push_str("...[truncated]");
    }
    store.append(stream, text);
    line_buf.clear();
}

fn write_entry_to_file(inner: &mut Inner, entry: &LogEntry) {
    let formatted = format!(
        "[{}] [{}] {}\n",
        entry.timestamp_unix_ms,
        entry.stream.tag(),
        entry.line
    );
    let bytes = formatted.as_bytes();

    if inner.current_size.saturating_add(bytes.len() as u64) > inner.max_file_bytes {
        rotate_files(inner);
    }

    if inner.writer.is_none()
        && let Some(writer) = open_log_writer(&inner.log_path)
    {
        inner.writer = Some(writer);
    }

    if let Some(writer) = inner.writer.as_mut()
        && writer.write_all(bytes).is_ok()
    {
        let _ = writer.flush();
        inner.current_size = inner.current_size.saturating_add(bytes.len() as u64);
    }
}

fn open_log_writer(path: &Path) -> Option<BufWriter<File>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = crate::paths::ensure_dir_secure(parent)
    {
        tracing::warn!(
            "Refusing insecure log directory '{}': {err}",
            parent.display()
        );
        return None;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || meta.is_dir())
    {
        tracing::warn!(
            "Refusing non-regular or symlinked log file '{}'",
            path.display()
        );
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path).ok()?;
    crate::paths::restrict_file_permissions(path);
    Some(BufWriter::new(file))
}

fn rotate_files(inner: &mut Inner) {
    if let Some(mut w) = inner.writer.take() {
        let _ = w.flush();
    }

    if inner.max_rotated_files == 0 {
        if std::fs::remove_file(&inner.log_path).is_ok()
            || !inner.log_path.exists()
            || truncate_log_file(&inner.log_path)
        {
            inner.current_size = 0;
        } else {
            inner.current_size = std::fs::metadata(&inner.log_path)
                .map(|m| m.len())
                .unwrap_or(inner.current_size);
        }
        return;
    }

    let oldest = rotated_path(&inner.log_path, inner.max_rotated_files);
    let _ = std::fs::remove_file(&oldest);

    for idx in (1..inner.max_rotated_files).rev() {
        let src = rotated_path(&inner.log_path, idx);
        let dst = rotated_path(&inner.log_path, idx + 1);
        if src.exists() {
            let _ = std::fs::rename(&src, &dst);
        }
    }

    if !inner.log_path.exists() {
        inner.current_size = 0;
        return;
    }

    let first = rotated_path(&inner.log_path, 1);
    if std::fs::rename(&inner.log_path, &first).is_ok() || truncate_log_file(&inner.log_path) {
        inner.current_size = 0;
    } else {
        inner.current_size = std::fs::metadata(&inner.log_path)
            .map(|m| m.len())
            .unwrap_or(inner.current_size);
    }
}

fn truncate_log_file(path: &Path) -> bool {
    OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .is_ok()
}

fn rotated_path(base: &Path, index: usize) -> PathBuf {
    PathBuf::from(format!("{}.{index}", base.display()))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_log_files_and_supports_since_pagination() {
        let root = std::env::temp_dir().join(format!("speedia_logs_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let log_path = root.join("llama-server.log");

        let store = EngineLogStore::with_limits(log_path.clone(), 128, 2, 16);
        for i in 0..10 {
            store.append(
                LogStream::Stdout,
                format!("line {i} with enough padding to trigger rotation"),
            );
        }

        assert!(log_path.is_file());
        assert!(rotated_path(&log_path, 1).is_file());
        assert!(rotated_path(&log_path, 2).is_file());
        assert!(!rotated_path(&log_path, 3).is_file());

        let snap = store.read_since(Some(8), 10);
        assert_eq!(snap.lines.len(), 3);
        assert_eq!(snap.lines[0].seq, 8);
        assert_eq!(snap.lines[2].seq, 10);
        assert_eq!(snap.next_seq, 11);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn drain_pipe_survives_non_utf8_and_bounds_oversized_lines() {
        let root =
            std::env::temp_dir().join(format!("speedia_logs_non_utf8_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let log_path = root.join("llama-server.log");
        let store = EngineLogStore::with_limits(log_path, DEFAULT_MAX_LOG_BYTES, 1, 64);

        let mut payload = Vec::new();
        payload.extend_from_slice(b"path: C:\\M\xA0ximo\\\xFF\xFEmodel.gguf\r\n");
        payload.extend_from_slice(&vec![b'A'; 512]);
        payload.push(b'\n');
        payload.extend_from_slice(b"error: failed to mlock model");

        let mut cursor = std::io::Cursor::new(payload.clone());
        drain_pipe_to_logs(&mut cursor, LogStream::Stderr, &store, 64);
        assert_eq!(
            cursor.position() as usize,
            payload.len(),
            "reader must drain full pipe to EOF"
        );

        let snap = store.read_since(None, 16);
        assert_eq!(snap.lines.len(), 3);
        assert!(snap.lines[0].line.contains("model.gguf"));
        assert!(snap.lines[0].line.contains('\u{FFFD}'));
        assert!(snap.lines[1].line.starts_with(&"A".repeat(64)));
        assert!(snap.lines[1].line.ends_with("...[truncated]"));
        assert_eq!(snap.lines[2].line, "error: failed to mlock model");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pipe_reader_handles_join_waits_past_50ms_and_bounds_stalled_threads() {
        let root =
            std::env::temp_dir().join(format!("speedia_logs_join_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let log_path = root.join("llama-server.log");
        let store = EngineLogStore::with_limits(log_path, DEFAULT_MAX_LOG_BYTES, 1, 64);

        let start_seq = store.next_seq();
        let store_clone = store.clone();
        let mut handles = PipeReaderHandles {
            stdout: None,
            stderr: Some(std::thread::spawn(move || {
                // Simulate a slow stderr drain taking > 50 ms after child exit.
                std::thread::sleep(Duration::from_millis(80));
                store_clone.append(LogStream::Stderr, "error: failed to mlock model");
            })),
        };

        assert!(
            handles.join_with_timeout(Duration::from_millis(500)),
            "join_with_timeout must wait for slow reader thread to finish flushing"
        );
        let snap = store.read_since(Some(start_seq), 10);
        assert_eq!(snap.lines.len(), 1);
        assert_eq!(snap.lines[0].line, "error: failed to mlock model");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rotate_files_keeps_log_bounded_when_rename_fails() {
        let root = std::env::temp_dir().join(format!(
            "speedia_logs_rotate_fail_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let log_path = root.join("llama-server.log");
        // Block rename to `llama-server.log.1` with a non-empty directory.
        let blocking_dir = rotated_path(&log_path, 1);
        std::fs::create_dir_all(&blocking_dir).expect("create blocking dir");
        std::fs::write(blocking_dir.join("keep"), b"x").expect("populate blocking dir");

        let store = EngineLogStore::with_limits(log_path.clone(), 128, 1, 16);
        for i in 0..8 {
            store.append(
                LogStream::Stdout,
                format!("line {i} padding to exceed 128 bytes limit easily"),
            );
        }

        let final_len = std::fs::metadata(&log_path).expect("log metadata").len();
        assert!(
            final_len <= 128,
            "when rename fails, log file must truncate instead of growing unboundedly (len={final_len})"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_log_writer_secures_parent_dir_and_log_file_permissions() {
        let root =
            std::env::temp_dir().join(format!("speedia_v11_log_perms_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let logs_dir = root.join("logs");
        let log_path = logs_dir.join("llama-server.log");

        let store = EngineLogStore::with_limits(log_path.clone(), 4096, 1, 16);
        store.append(LogStream::Stdout, "secure log test line");
        assert!(log_path.is_file());

        #[cfg(target_os = "windows")]
        assert!(
            crate::paths::has_protected_windows_dacl(&logs_dir).expect("inspect logs dir DACL"),
            "open_log_writer must apply SE_DACL_PROTECTED owner-only ACL to logs directory"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&logs_dir)
                .expect("logs dir meta")
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(&log_path)
                .expect("log file meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
