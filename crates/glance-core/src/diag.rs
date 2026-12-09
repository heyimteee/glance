//! Low-volume in-app diagnostics for product flows that must be observable in the field.
//!
//! One product log for the whole product (`<data root>/Logs/Glance.log`); the dev-only
//! Settings geometry trace is replaced in #91. Every line is a single event:
//!
//! ```text
//! t=1767000000123 lvl=info code=calendar.fetch week=1 store_gen=4
//! ```
//!
//! - **Stable event codes** (`area.event`) and `key=value` fields; values with spaces, quotes or
//!   control characters are quoted and escaped, so a line is always one line.
//! - **Callers never touch the filesystem.** Events go to a bounded queue served by one writer
//!   thread that sleeps while idle; a full queue drops the event (counted, then reported).
//! - **Bounded.** A rendered line is cut at 16 KiB (` truncated=true`), the file rotates to
//!   `Glance.log.1` at 512 KiB, and a session accepts 512 KiB, so a runaway loop cannot rotate
//!   the early evidence away. Both files are owner-only (0600); `Logs` is 0700 on Unix.
//! - **Personal values are keyed hashes** (`h:<12 hex>`). The 128-bit key is generated once and
//!   stored beside the log in `Logs/.diag-key` (0600), never inside a line. The same value on
//!   the same install hashes alike; another install cannot reproduce it. This gives
//!   correlation, not anonymity from someone who holds that key.
//! - This is not a tracing framework: log state transitions, never per-frame or sampled data.
//!
//! With no logger started, every call is a no-op.

use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::fmt::{Display, Write as _};
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::worker::{WorkerConfig, WorkerHandle};

/// Longest rendered line. Longer events are cut on a UTF-8 boundary and marked
/// `truncated=true`, so one runaway value cannot break the file-size bound.
pub const MAX_LINE_BYTES: usize = 16 * 1024;

/// Personal values are hashed over at most this many leading bytes; hashing a gigabyte-long
/// string on the caller's thread would be its own problem.
const PRIVATE_HASH_INPUT_MAX: usize = 4 * 1024;

const TRUNCATION_MARKER: &str = " truncated=true\n";

/// A configured file cap below this is clamped: every line would otherwise rotate.
const MIN_FILE_BYTES: u64 = 256;

/// An error summarised for the log: a stable category and, when it wraps one, the inner
/// [`io::ErrorKind`]. The error's `Display` is never logged, because it can contain an
/// absolute path or personal content.
pub trait ErrorSummary {
    /// Stable category such as `io`, `parse` or `serialize`.
    fn kind(&self) -> &'static str;
    /// The inner I/O kind when the error wraps one.
    fn io_kind(&self) -> Option<io::ErrorKind> {
        None
    }
    /// The path involved, if any; it is logged only through [`Event::private`].
    fn path(&self) -> Option<&Path> {
        None
    }
}

impl ErrorSummary for io::Error {
    fn kind(&self) -> &'static str {
        "io"
    }

    fn io_kind(&self) -> Option<io::ErrorKind> {
        Some(self.kind())
    }
}

impl Event {
    /// Adds `kind` and `io_kind` for an error, and a hashed `path` when it carries one.
    pub fn error(self, error: &impl ErrorSummary) -> Self {
        let mut event = self.field("kind", error.kind());
        if let Some(io_kind) = error.io_kind() {
            event = event.field("io_kind", format_args!("{io_kind:?}"));
        }
        if let Some(path) = error.path() {
            event = event.private("path", path.display().to_string());
        }
        event
    }
}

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
#[derive(Debug)]
pub struct Config {
    pub path: PathBuf,
    /// Pending events beyond this are dropped instead of blocking the caller.
    pub queue_depth: usize,
    /// When the file would grow past this, it is renamed to `<name>.1` (replacing the older
    /// one) and a fresh file starts. A file can hold this plus one rendered line, so disk use
    /// is bounded by roughly twice this; nothing is truncated for length.
    pub max_file_bytes: u64,
    /// Bytes accepted per process. Past this, one `diag.cap_reached` line is written and
    /// later events are ignored. Keep it around `max_file_bytes` (the default): at that size
    /// the first part of the session is still in `.1` when the cap is reached, so a runaway
    /// loop cannot rotate the early evidence away.
    pub max_bytes_per_session: u64,
    /// Most recent lines kept in memory for a diagnostics snapshot.
    pub recent_capacity: usize,
    /// Write personal values (song titles, file names) in plain text instead of hashed.
    /// Off by default; only for a user who chooses to share a fuller log.
    pub reveal_private: bool,
    /// Test seam: the writer thread blocks on this receiver before writing any queued event,
    /// so a test can hold the queue full deterministically. The product leaves it `None`.
    #[doc(hidden)]
    pub writer_gate: Option<Receiver<()>>,
}

impl Config {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            queue_depth: 256,
            max_file_bytes: 512 * 1024,
            max_bytes_per_session: 512 * 1024,
            recent_capacity: 128,
            reveal_private: false,
            writer_gate: None,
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

/// True for the stable `area.event` codes and `key` names: lowercase ASCII, digits, `.` and `_`.
fn is_stable_token(token: &str) -> bool {
    !token.is_empty()
        && token.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'_'
        })
}

/// Starts an event with a stable `area.event` code.
pub fn event(level: Level, code: &'static str) -> Event {
    debug_assert!(
        is_stable_token(code),
        "event code must be [a-z0-9_.]: {code:?}"
    );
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
        debug_assert!(
            is_stable_token(key),
            "field key must be [a-z0-9_.]: {key:?}"
        );
        self.fields.push((key, Value::Public(value.to_string())));
        self
    }

    /// Adds a field holding personal content (a song title, a file name). It is written as a
    /// stable short keyed hash (`h:1a2b3c4d5e6f`) unless the log reveals private values.
    pub fn private(mut self, key: &'static str, value: impl AsRef<str>) -> Self {
        debug_assert!(
            is_stable_token(key),
            "field key must be [a-z0-9_.]: {key:?}"
        );
        self.fields
            .push((key, Value::Private(value.as_ref().to_owned())));
        self
    }

    fn render(&self, now_ms: u128, reveal_private: bool, hash_key: HashKey) -> String {
        let mut line = format!("t={now_ms} lvl={} code={}", self.level.label(), self.code);
        for (key, value) in &self.fields {
            write!(line, " {key}=").ok();
            match value {
                Value::Public(value) => push_value(&mut line, value),
                Value::Private(value) if reveal_private => push_value(&mut line, value),
                Value::Private(value) => {
                    write!(
                        line,
                        "h:{:012x}",
                        short_hash(hash_input(value), hash_key) >> 16
                    )
                    .ok();
                }
            }
        }
        line.push('\n');
        cap_line(line)
    }
}

/// Cuts a rendered line to [`MAX_LINE_BYTES`] on a character boundary and marks the cut.
fn cap_line(mut line: String) -> String {
    if line.len() <= MAX_LINE_BYTES {
        return line;
    }
    let mut cut = MAX_LINE_BYTES - TRUNCATION_MARKER.len();
    while !line.is_char_boundary(cut) {
        cut -= 1;
    }
    line.truncate(cut);
    line.push_str(TRUNCATION_MARKER);
    line
}

/// The leading bytes of a personal value that are hashed (a valid slice boundary).
fn hash_input(value: &str) -> &str {
    if value.len() <= PRIVATE_HASH_INPUT_MAX {
        return value;
    }
    let mut cut = PRIVATE_HASH_INPUT_MAX;
    while !value.is_char_boundary(cut) {
        cut -= 1;
    }
    &value[..cut]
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

/// A per-install key for [`short_hash`]. It lives in `Logs/.diag-key` (owner-only), never in
/// the log itself, so two installs cannot be joined by comparing hashes.
type HashKey = (u64, u64);

const KEY_FILE: &str = ".diag-key";

/// A stable keyed 64-bit hash: the same value on the same install always hashes alike, so
/// lines can be correlated; a different install cannot reproduce it without the key. This is
/// correlation, not anonymity from someone who holds `Logs/.diag-key`.
fn short_hash(value: &str, key: HashKey) -> u64 {
    #[allow(deprecated)]
    let mut hasher = std::hash::SipHasher::new_with_keys(key.0, key.1);
    hasher.write(value.as_bytes());
    hasher.finish()
}

/// Draws a fresh 128-bit key from the process RNG (`RandomState` is seeded from the OS).
fn random_hash_key() -> HashKey {
    let draw = |seed: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(seed);
        hasher.finish()
    };
    (draw(0x9e37_79b9_7f4a_7c15), draw(0xd1b5_4a32_d192_ed03))
}

fn parse_hash_key(raw: &str) -> Option<HashKey> {
    let raw = raw.trim();
    if raw.len() != 32 || !raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let high = u64::from_str_radix(&raw[..16], 16).ok()?;
    let low = u64::from_str_radix(&raw[16..], 16).ok()?;
    Some((high, low))
}

/// Loads the install key next to the log, creating it owner-only on first use. The key is
/// written once and read on every later start, so hashes stay comparable across runs.
fn load_or_create_hash_key(log_path: &Path) -> io::Result<HashKey> {
    let path = key_path(log_path);
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            if let Some(key) = parse_hash_key(&raw) {
                return Ok(key);
            }
        }
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        Err(_) => {}
    }
    let key = random_hash_key();
    let raw = format!("{:016x}{:016x}\n", key.0, key.1);
    write_restricted(&path, raw.as_bytes())?;
    Ok(key)
}

fn key_path(log_path: &Path) -> PathBuf {
    match log_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(KEY_FILE),
        None => PathBuf::from(KEY_FILE),
    }
}

/// Creates (or replaces) `path` with owner-only permissions and writes `bytes`.
fn write_restricted(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        let mut file = options.open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let mut file = options.open(path)?;
        file.write_all(bytes)
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

enum Msg {
    Line(String),
    /// Carries the writer's verdict: `true` only when every line so far reached the file.
    Flush(SyncSender<bool>),
}

/// A running log: a bounded queue in front of one writer thread.
pub struct Logger {
    tx: SyncSender<Msg>,
    reveal_private: bool,
    hash_key: HashKey,
    /// Events dropped on a full queue and not yet reported in the log.
    dropped: AtomicU64,
    /// Bytes accepted this session, against `max_bytes`.
    accepted_bytes: AtomicU64,
    max_bytes: u64,
    /// Set once the `diag.cap_reached` notice has been queued.
    cap_reported: AtomicBool,
    recent: Mutex<VecDeque<String>>,
    recent_capacity: usize,
    /// Managed writer-thread handle (#116). Declared last so on drop `tx` closes first:
    /// the writer drains the queue and exits, then this handle's bounded stop joins it.
    /// The process-global logger is never dropped, so the writer lives for the process.
    #[allow(dead_code)]
    _worker: WorkerHandle,
}

impl Logger {
    /// Opens (creating if needed) the log file and starts the writer thread.
    pub fn start(config: Config) -> io::Result<Self> {
        if let Some(parent) = config
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            ensure_log_dir(parent)?;
        }
        let max_file_bytes = config.max_file_bytes.max(MIN_FILE_BYTES);
        let mut sink = FileSink::open(config.path.clone(), max_file_bytes)?;
        // The header carries no private values, so it is written before the install key is
        // loaded: a path that cannot be written (for example `/dev/full`) fails here without
        // touching a key beside it.
        let header = event(Level::Info, "diag.session_start")
            .field("pid", std::process::id())
            .render(now_ms(), false, (0, 0));
        sink.write_line(&header)?;
        let hash_key = load_or_create_hash_key(&config.path)?;
        let (tx, rx) = mpsc::sync_channel(config.queue_depth.max(1));
        let gate = config.writer_gate;
        let max_bytes = config.max_bytes_per_session.max(1);
        let worker = WorkerHandle::spawn(WorkerConfig::new("glance-diag"), move |_token| {
            sink.run(rx, gate)
        })?;
        Ok(Self {
            tx,
            reveal_private: config.reveal_private,
            hash_key,
            dropped: AtomicU64::new(0),
            accepted_bytes: AtomicU64::new(0),
            max_bytes,
            cap_reported: AtomicBool::new(false),
            recent: Mutex::new(VecDeque::with_capacity(config.recent_capacity)),
            recent_capacity: config.recent_capacity,
            _worker: worker,
        })
    }

    /// Queues one event. Never blocks: a full queue drops the event, and the number of dropped
    /// events is written as a `diag.dropped` event once the queue has room again.
    pub fn emit(&self, event: Event) {
        let line = event.render(now_ms(), self.reveal_private, self.hash_key);
        let prior = self
            .accepted_bytes
            .fetch_add(line.len() as u64, Ordering::Relaxed);
        if prior >= self.max_bytes {
            self.report_cap();
            return;
        }
        match self.tx.try_send(Msg::Line(line.clone())) {
            Ok(()) => {
                // `recent` mirrors the queue: an accepted-but-dropped line is not remembered.
                self.remember(&line);
                self.report_dropped(None);
            }
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Events dropped on a full queue (and not yet reported by `diag.dropped`).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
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
    /// reach the OS file. This flushes the process buffer; it does not `fsync`, so a power loss
    /// can still lose recent lines. Returns `false` if the writer did not catch up in time or a
    /// write failed.
    pub fn flush(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.report_dropped(Some(deadline));
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if !self.send_until(Msg::Flush(ack_tx), deadline) {
            return false;
        }
        ack_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(false)
    }

    /// Queues the one `diag.cap_reached` notice once the session byte cap is reached.
    fn report_cap(&self) {
        if !self.cap_reported.swap(true, Ordering::Relaxed) {
            let notice = event(Level::Warn, "diag.cap_reached")
                .field("bytes", self.max_bytes)
                .render(now_ms(), self.reveal_private, self.hash_key);
            if self.tx.try_send(Msg::Line(notice)).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Writes the pending drop count. Without a deadline it never waits.
    fn report_dropped(&self, deadline: Option<Instant>) {
        let count = self.dropped.swap(0, Ordering::Relaxed);
        if count == 0 {
            return;
        }
        let line = event(Level::Warn, "diag.dropped")
            .field("count", count)
            .render(now_ms(), self.reveal_private, self.hash_key);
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
    /// A write, chmod or rotation failed. No further line is written, and `flush` says so.
    failed: bool,
    /// The one stderr fallback has been printed.
    stderr_reported: bool,
}

impl FileSink {
    fn open(path: PathBuf, max_len: u64) -> io::Result<Self> {
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > max_len) {
            // Older builds created the log world-readable. Tighten it *before* the rename,
            // otherwise the rotated file would keep the old permissions.
            tighten_file(&path)?;
            std::fs::rename(&path, rotated_path(&path))?;
        }
        let file = open_append(&path)?;
        let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        Ok(Self {
            path,
            file,
            len,
            max_len,
            failed: false,
            stderr_reported: false,
        })
    }

    fn run(&mut self, rx: Receiver<Msg>, gate: Option<Receiver<()>>) {
        if let Some(gate) = gate {
            gate.recv().ok();
        }
        while let Ok(msg) = rx.recv() {
            match msg {
                Msg::Line(line) => {
                    if let Err(err) = self.write_line(&line) {
                        self.fail(err);
                    }
                }
                Msg::Flush(ack) => {
                    if let Err(err) = self.file.flush() {
                        self.fail(err);
                    }
                    ack.try_send(!self.failed).ok();
                }
            }
        }
    }

    fn write_line(&mut self, line: &str) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("diagnostic writer already failed"));
        }
        let bytes = line.len() as u64;
        if self.len > 0 && self.len + bytes > self.max_len {
            self.rotate()?;
        }
        self.file.write_all(line.as_bytes())?;
        self.len += bytes;
        Ok(())
    }

    /// Renames the current file and starts a fresh one. The permissions are tightened first,
    /// and a failure after the rename stops writes: the open handle would otherwise keep
    /// appending to the rotated file.
    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        tighten_file(&self.path)?;
        std::fs::rename(&self.path, rotated_path(&self.path))?;
        let file = open_append(&self.path)?;
        self.file = file;
        self.len = 0;
        Ok(())
    }

    /// Records a writer failure and prints the single stderr fallback (the file is unusable).
    fn fail(&mut self, err: io::Error) {
        self.failed = true;
        if !self.stderr_reported {
            self.stderr_reported = true;
            eprintln!("diag.write_failed io_kind={:?}", err.kind());
        }
    }
}

fn rotated_path(path: &std::path::Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".1");
    path.with_file_name(name)
}

/// Creates (or tightens) the app-owned log directory owner-only.
fn ensure_log_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let existed = dir.exists();
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)?;
        // `mode` only applies to newly created directories; tighten an old app-owned one
        // too. An existing directory we do not own (a test pointing the log at a device) is
        // left as it is instead of failing the whole log.
        let tightened = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        if existed {
            tightened.ok();
            Ok(())
        } else {
            tightened
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Makes `path` owner-only. Called before a rename so a rotated log cannot stay world-readable.
fn tighten_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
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
        // Never chmod a device or other special file; only the log itself is tightened.
        if file.metadata().is_ok_and(|meta| meta.is_file()) {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    options.open(path)
}

static GLOBAL: OnceLock<Logger> = OnceLock::new();
/// Serialises the check-then-set in [`start`], so two threads cannot both create a writer and
/// write two session headers.
static START_LOCK: Mutex<()> = Mutex::new(());

/// Starts the process log. The first successful call wins; later calls (or a failure to open
/// the file) return `false`, so a harness can never retarget a running product's log.
pub fn start(config: Config) -> bool {
    let _started = START_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if GLOBAL.get().is_some() {
        return false;
    }
    match Logger::start(config) {
        Ok(logger) => GLOBAL.set(logger).is_ok(),
        Err(_) => false,
    }
}

/// Waits up to `timeout` for the process log to reach the OS file (no `fsync`); `false`
/// before [`start`] or after a write failure.
pub fn flush(timeout: Duration) -> bool {
    GLOBAL.get().is_some_and(|logger| logger.flush(timeout))
}

/// The process log's most recent lines (newest last); empty before [`start`].
pub fn recent() -> Vec<String> {
    GLOBAL.get().map(Logger::recent).unwrap_or_default()
}

/// Logs every panic (contained or not) as `code=panic` with its message (hashed), location
/// and thread, flushes briefly, then runs the previously installed hook. Idempotent: the
/// process installs it once.
pub fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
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
                .private("message", message)
                .field("location", location)
                .field("thread", thread.name().unwrap_or("unnamed"))
                .emit();
            flush(Duration::from_millis(50));
            previous(info);
        }));
    });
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
