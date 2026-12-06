//! Low-volume in-app diagnostics for product flows that must be observable in the field.
//!
//! One structured log for the whole product (`<data root>/Logs/Glance.log`). Every line is a
//! single event:
//!
//! ```text
//! t=1767000000123 lvl=info code=calendar.fetch week=1 store_gen=4
//! ```
//!
//! - **Stable event codes** (`area.event`) and `key=value` fields; values with spaces, quotes or
//!   control characters are quoted and escaped, so a line is always one line.
//! - **Callers never touch the filesystem.** Events go to a bounded queue served by one writer
//!   thread that sleeps while idle; a full queue drops the event (counted, then reported).
//! - This is not a tracing framework: log state transitions, never per-frame or sampled data.
//!
//! With no logger started, every call is a no-op.

use std::collections::VecDeque;
use std::fmt::{Display, Write as _};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Severity of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    const fn label(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Where and how the log is written.
#[derive(Clone, Debug)]
pub struct Config {
    pub path: PathBuf,
    /// Pending events beyond this are dropped instead of blocking the caller.
    pub queue_depth: usize,
    /// When the file would grow past this, it is renamed to `<name>.1` (replacing the older
    /// one) and a fresh file starts. Disk use is bounded by twice this; nothing is truncated.
    pub max_file_bytes: u64,
    /// Events accepted per process. Past this, one `diag.cap_reached` line is written and
    /// later events are ignored, so a runaway loop cannot rotate the early evidence away.
    pub max_lines_per_session: u64,
    /// Most recent lines kept in memory for a diagnostics snapshot.
    pub recent_capacity: usize,
    /// Write personal values (song titles, file names) in plain text instead of hashed.
    /// Off by default; only for a user who chooses to share a fuller log.
    pub reveal_private: bool,
}

impl Config {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            queue_depth: 256,
            max_file_bytes: 512 * 1024,
            max_lines_per_session: 20_000,
            recent_capacity: 128,
            reveal_private: false,
        }
    }
}

/// One diagnostic event, built by [`event`] and written by [`Event::emit`] or [`Logger::emit`].
#[derive(Debug)]
#[must_use = "an event is only written when emitted"]
pub struct Event {
    level: Level,
    code: &'static str,
    fields: Vec<(&'static str, Value)>,
}

#[derive(Debug)]
enum Value {
    Public(String),
    /// Personal content: hashed unless the log is configured to reveal it.
    Private(String),
}

/// Starts an event with a stable `area.event` code.
pub fn event(level: Level, code: &'static str) -> Event {
    Event {
        level,
        code,
        fields: Vec::new(),
    }
}

impl Event {
    /// Writes the event to the process log; a no-op before [`start`].
    pub fn emit(self) {
        if let Some(logger) = GLOBAL.get() {
            logger.emit(self);
        }
    }

    /// Adds a `key=value` field.
    pub fn field(mut self, key: &'static str, value: impl Display) -> Self {
        self.fields.push((key, Value::Public(value.to_string())));
        self
    }

    /// Adds a field holding personal content (a song title, a file name). It is written as a
    /// stable short hash (`h:1a2b3c4d`) unless the log reveals private values.
    pub fn private(mut self, key: &'static str, value: impl AsRef<str>) -> Self {
        self.fields
            .push((key, Value::Private(value.as_ref().to_owned())));
        self
    }

    fn render(&self, now_ms: u128, reveal_private: bool) -> String {
        let mut line = format!("t={now_ms} lvl={} code={}", self.level.label(), self.code);
        for (key, value) in &self.fields {
            write!(line, " {key}=").ok();
            match value {
                Value::Public(value) => push_value(&mut line, value),
                Value::Private(value) if reveal_private => push_value(&mut line, value),
                Value::Private(value) => {
                    write!(line, "h:{:08x}", short_hash(value)).ok();
                }
            }
        }
        line.push('\n');
        line
    }
}

fn push_value(line: &mut String, value: &str) {
    let needs_quotes = value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '=' || c == '\\' || c.is_control());
    if !needs_quotes {
        line.push_str(value);
        return;
    }
    line.push('"');
    for c in value.chars() {
        match c {
            '"' => line.push_str("\\\""),
            '\\' => line.push_str("\\\\"),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            c if c.is_control() => {
                write!(line, "\\u{{{:x}}}", u32::from(c)).ok();
            }
            c => line.push(c),
        }
    }
    line.push('"');
}

/// FNV-1a folded to 32 bits: stable across runs and platforms, enough to correlate one value
/// across lines without writing it.
fn short_hash(value: &str) -> u32 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash ^ (hash >> 32)) as u32
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

enum Msg {
    Line(String),
    Flush(SyncSender<()>),
}

/// A running log: a bounded queue in front of one writer thread.
pub struct Logger {
    tx: SyncSender<Msg>,
    reveal_private: bool,
    /// Events dropped on a full queue and not yet reported in the log.
    dropped: AtomicU64,
    /// Events accepted this session, against `max_lines`.
    accepted: AtomicU64,
    max_lines: u64,
    recent: Mutex<VecDeque<String>>,
    recent_capacity: usize,
}

impl Logger {
    /// Opens (creating if needed) the log file and starts the writer thread.
    pub fn start(config: Config) -> io::Result<Self> {
        if let Some(parent) = config
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut sink = FileSink::open(config.path.clone(), config.max_file_bytes)?;
        let header = event(Level::Info, "diag.session_start")
            .field("pid", std::process::id())
            .render(now_ms(), false);
        sink.write_line(&header);
        let (tx, rx) = mpsc::sync_channel(config.queue_depth.max(1));
        std::thread::Builder::new()
            .name("glance-diag".into())
            .spawn(move || sink.run(rx))?;
        Ok(Self {
            tx,
            reveal_private: config.reveal_private,
            dropped: AtomicU64::new(0),
            accepted: AtomicU64::new(0),
            max_lines: config.max_lines_per_session,
            recent: Mutex::new(VecDeque::with_capacity(config.recent_capacity)),
            recent_capacity: config.recent_capacity,
        })
    }

    /// Queues one event. Never blocks: a full queue drops the event, and the number of dropped
    /// events is written as a `diag.dropped` event once the queue has room again.
    pub fn emit(&self, event: Event) {
        let seen = self.accepted.fetch_add(1, Ordering::Relaxed);
        if seen >= self.max_lines {
            if seen == self.max_lines {
                let notice = self::event(Level::Warn, "diag.cap_reached")
                    .field("lines", self.max_lines)
                    .render(now_ms(), self.reveal_private);
                if self.tx.try_send(Msg::Line(notice)).is_err() {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            return;
        }
        let line = event.render(now_ms(), self.reveal_private);
        self.remember(&line);
        match self.tx.try_send(Msg::Line(line)) {
            Ok(()) => self.report_dropped(None),
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The most recent lines (newest last), whether or not they have reached the file yet.
    pub fn recent(&self) -> Vec<String> {
        self.recent
            .lock()
            .map(|recent| {
                recent
                    .iter()
                    .map(|line| line.trim_end().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn remember(&self, line: &str) {
        if self.recent_capacity == 0 {
            return;
        }
        // `try_lock`: best effort, so the panic hook can never deadlock on a lock held by the
        // panicking thread.
        if let Ok(mut recent) = self.recent.try_lock() {
            if recent.len() == self.recent_capacity {
                recent.pop_front();
            }
            recent.push_back(line.to_owned());
        }
    }

    /// Waits up to `timeout` for every event queued so far (and any pending drop report) to
    /// reach the file. Returns `false` if the writer did not catch up in time.
    pub fn flush(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.report_dropped(Some(deadline));
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if !self.send_until(Msg::Flush(ack_tx), deadline) {
            return false;
        }
        ack_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_ok()
    }

    /// Writes the pending drop count. Without a deadline it never waits.
    fn report_dropped(&self, deadline: Option<Instant>) {
        let count = self.dropped.swap(0, Ordering::Relaxed);
        if count == 0 {
            return;
        }
        let line = event(Level::Warn, "diag.dropped")
            .field("count", count)
            .render(now_ms(), self.reveal_private);
        let sent = match deadline {
            Some(deadline) => self.send_until(Msg::Line(line), deadline),
            None => self.tx.try_send(Msg::Line(line)).is_ok(),
        };
        if !sent {
            self.dropped.fetch_add(count, Ordering::Relaxed);
        }
    }

    /// Sends, retrying on a full queue until `deadline`.
    fn send_until(&self, mut msg: Msg, deadline: Instant) -> bool {
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(back)) => {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    msg = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

/// The writer thread's file: appends lines and rotates by rename.
struct FileSink {
    path: PathBuf,
    file: File,
    len: u64,
    max_len: u64,
}

impl FileSink {
    fn open(path: PathBuf, max_len: u64) -> io::Result<Self> {
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > max_len) {
            std::fs::rename(&path, rotated_path(&path))?;
        }
        let file = open_append(&path)?;
        let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        Ok(Self {
            path,
            file,
            len,
            max_len,
        })
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        while let Ok(msg) = rx.recv() {
            match msg {
                Msg::Line(line) => self.write_line(&line),
                Msg::Flush(ack) => {
                    self.file.flush().ok();
                    ack.try_send(()).ok();
                }
            }
        }
    }

    fn write_line(&mut self, line: &str) {
        let bytes = line.len() as u64;
        if self.len > 0 && self.len + bytes > self.max_len {
            self.rotate();
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.len += bytes;
        }
    }

    fn rotate(&mut self) {
        self.file.flush().ok();
        if std::fs::rename(&self.path, rotated_path(&self.path)).is_err() {
            return;
        }
        if let Ok(file) = open_append(&self.path) {
            self.file = file;
            self.len = 0;
        }
    }
}

fn rotated_path(path: &std::path::Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".1");
    path.with_file_name(name)
}

/// Opens for append, creating the file owner-only. An existing file is tightened too: older
/// builds created the log world-readable.
fn open_append(path: &std::path::Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let file = options.open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    options.open(path)
}

static GLOBAL: OnceLock<Logger> = OnceLock::new();

/// Starts the process log. The first successful call wins; later calls (or a failure to open
/// the file) return `false`, so a harness can never retarget a running product's log.
pub fn start(config: Config) -> bool {
    if GLOBAL.get().is_some() {
        return false;
    }
    match Logger::start(config) {
        Ok(logger) => GLOBAL.set(logger).is_ok(),
        Err(_) => false,
    }
}

/// Waits up to `timeout` for the process log to reach disk; `false` before [`start`].
pub fn flush(timeout: Duration) -> bool {
    GLOBAL.get().is_some_and(|logger| logger.flush(timeout))
}

/// The process log's most recent lines (newest last); empty before [`start`].
pub fn recent() -> Vec<String> {
    GLOBAL.get().map(Logger::recent).unwrap_or_default()
}

/// Logs every panic (contained or not) as `code=panic` with its message, location and thread,
/// flushes briefly, then runs the previously installed hook.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|message| (*message).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_owned());
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_default();
        let thread = std::thread::current();
        event(Level::Error, "panic")
            .field("message", message)
            .field("location", location)
            .field("thread", thread.name().unwrap_or("unnamed"))
            .emit();
        flush(Duration::from_millis(50));
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emitting_before_start_is_a_noop() {
        event(Level::Info, "early.line").field("n", 1).emit();
        assert!(recent().is_empty());
    }
}
