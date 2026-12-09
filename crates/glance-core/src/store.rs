//! Reusable persistence store for versioned, validated JSON and TOML files.
//!
//! Every persisted file in Glance shares the same durability contract:
//!
//! - **Atomic write:** serialize into a unique sibling temporary file in the same directory,
//!   `fsync` the file, preserve the previous valid file as `<name>.bak`, `rename` onto the
//!   target path, and best-effort `fsync` the parent directory.
//! - **Schema version:** every saved document carries `schema_version`. Legacy unversioned files
//!   load cleanly and upgrade on the next save; incompatible versions (`0` or newer than
//!   supported) are quarantined instead of silently clobbered.
//! - **Validation hook:** callers supply a validation/clamping closure that returns both the
//!   repaired value and structured [`StoreRepair`] records, which are emitted to the diagnostic
//!   log (`store.repaired`).
//! - **Quarantine & backup recovery:** unreadable, invalid UTF-8, malformed, or schema-mismatched
//!   primary files are moved (or copied) to `<name>.corrupt-<unix-secs>[-n]` and logged via
//!   `store.quarantine`, then recovered from `<name>.bak` if valid or from `T::default()`.
//! - **Coalesced off-main-thread writes:** [`AsyncStoreWriter`] accepts non-blocking `enqueue`
//!   calls (microsecond lock only, zero caller-thread disk I/O), coalesces rapid bursts over a
//!   short debounce window, and flushes the latest value on [`AsyncStoreWriter::flush`] and `Drop`.

use std::fmt::{self, Display};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::diag::{self, ErrorSummary, Level};
use crate::worker::{WorkerConfig, WorkerHandle};

static STORE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default trailing debounce window for coalescing rapid updates on the background writer.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(120);

/// Default upper bound on how long continuous updates may delay a background write.
pub const DEFAULT_MAX_COALESCE: Duration = Duration::from_millis(300);

/// Default bounded wait used by [`AsyncStoreWriter`] on `Drop` to drain the final pending value.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Serialization format used by a [`Store`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreFormat {
    Json,
    Toml,
}

/// Raw parsed document passed to raw-aware validation hooks before/alongside typed decoding.
#[derive(Clone, Debug)]
pub enum RawDocument {
    Json(serde_json::Value),
    Toml(toml::Value),
}

impl RawDocument {
    /// Returns a top-level numeric field as `f64` when present as a float or integer.
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        match self {
            Self::Json(value) => value.as_object()?.get(key)?.as_f64(),
            Self::Toml(value) => match value.as_table()?.get(key)? {
                toml::Value::Float(v) => Some(*v),
                toml::Value::Integer(v) => Some(*v as f64),
                _ => None,
            },
        }
    }

    /// Returns the raw JSON value when this document was decoded as JSON.
    pub fn as_json(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Json(value) => Some(value),
            Self::Toml(_) => None,
        }
    }

    /// Returns the raw TOML value when this document was decoded as TOML.
    pub fn as_toml(&self) -> Option<&toml::Value> {
        match self {
            Self::Toml(value) => Some(value),
            Self::Json(_) => None,
        }
    }
}

/// One bounded-value clamp or normalization applied at the persistence boundary.
///
/// Both `from` and `to` must contain only public, non-personal tokens (numbers, enum labels,
/// counts) because repairs are written to the diagnostic log as public fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreRepair {
    pub field: &'static str,
    pub from: String,
    pub to: String,
}

impl StoreRepair {
    pub fn new(field: &'static str, from: impl Display, to: impl Display) -> Self {
        Self {
            field,
            from: from.to_string(),
            to: to.to_string(),
        }
    }
}

/// Errors returned by strict [`Store`] operations.
#[derive(Debug)]
pub enum StoreError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    InvalidUtf8 {
        path: PathBuf,
        source: std::string::FromUtf8Error,
    },
    ParseJson(serde_json::Error),
    ParseToml(toml::de::Error),
    SerializeJson(serde_json::Error),
    SerializeToml(toml::ser::Error),
    IncompatibleSchema {
        found: u32,
        supported: u32,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "store I/O error at {}: {source}", path.display())
            }
            Self::InvalidUtf8 { path, source } => {
                write!(
                    f,
                    "store file {} is not valid UTF-8: {source}",
                    path.display()
                )
            }
            Self::ParseJson(err) => write!(f, "failed to parse JSON store document: {err}"),
            Self::ParseToml(err) => write!(f, "failed to parse TOML store document: {err}"),
            Self::SerializeJson(err) => write!(f, "failed to serialize JSON store document: {err}"),
            Self::SerializeToml(err) => write!(f, "failed to serialize TOML store document: {err}"),
            Self::IncompatibleSchema { found, supported } => write!(
                f,
                "incompatible store schema_version {found} (supported: 1..={supported})"
            ),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidUtf8 { source, .. } => Some(source),
            Self::ParseJson(err) => Some(err),
            Self::ParseToml(err) => Some(err),
            Self::SerializeJson(err) => Some(err),
            Self::SerializeToml(err) => Some(err),
            Self::IncompatibleSchema { .. } => None,
        }
    }
}

impl ErrorSummary for StoreError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Io { .. } => "io",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::ParseJson(_) | Self::ParseToml(_) => "parse",
            Self::SerializeJson(_) | Self::SerializeToml(_) => "serialize",
            Self::IncompatibleSchema { .. } => "incompatible_schema",
        }
    }

    fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io { source, .. } => Some(source.kind()),
            _ => None,
        }
    }

    fn path(&self) -> Option<&Path> {
        match self {
            Self::Io { path, .. } | Self::InvalidUtf8 { path, .. } => Some(path),
            _ => None,
        }
    }
}

/// Privacy-safe summary of why a stored file could not be loaded cleanly.
///
/// Deliberately carries no error text: I/O and parse error strings can quote paths or values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreLoadError {
    Io(io::ErrorKind),
    InvalidUtf8,
    Parse,
    IncompatibleSchema { found: u32, supported: u32 },
}

impl StoreLoadError {
    fn from_store_error(err: &StoreError) -> Self {
        match err {
            StoreError::Io { source, .. } => Self::Io(source.kind()),
            StoreError::InvalidUtf8 { .. } => Self::InvalidUtf8,
            StoreError::ParseJson(_)
            | StoreError::ParseToml(_)
            | StoreError::SerializeJson(_)
            | StoreError::SerializeToml(_) => Self::Parse,
            StoreError::IncompatibleSchema { found, supported } => Self::IncompatibleSchema {
                found: *found,
                supported: *supported,
            },
        }
    }
}

impl ErrorSummary for StoreLoadError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::Parse => "parse",
            Self::IncompatibleSchema { .. } => "incompatible_schema",
        }
    }

    fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(kind) => Some(*kind),
            _ => None,
        }
    }
}

/// Outcome of loading a [`Store`] with fallback and quarantine handling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreLoadStatus {
    /// Primary file parsed cleanly (bounded fields may have been repaired).
    Loaded,
    /// Neither primary nor `.bak` exists yet (first launch); using `T::default()`.
    Missing,
    /// Primary was missing, unreadable, corrupt, or schema-incompatible; recovered from `.bak`.
    RecoveredFromBackup {
        /// `Some` when the primary existed and failed; `None` when the primary was missing.
        reason: Option<StoreLoadError>,
    },
    /// Primary failed and no usable `.bak` was available; fell back to `T::default()`.
    RecoveredFromCorrupt { reason: StoreLoadError },
}

/// Detailed result of loading a versioned document from a [`Store`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedStore<T> {
    pub value: T,
    pub status: StoreLoadStatus,
    /// Schema version found in the loaded document (`None` for legacy unversioned or default).
    pub loaded_schema_version: Option<u32>,
    /// Bounded-value repairs applied by the validator on load.
    pub repairs: Vec<StoreRepair>,
    /// Path of the quarantined corrupt/incompatible file, if one was preserved on disk.
    pub quarantined: Option<PathBuf>,
}

impl<T> LoadedStore<T> {
    /// `true` when the primary file loaded cleanly without fallback.
    pub fn is_clean(&self) -> bool {
        matches!(self.status, StoreLoadStatus::Loaded)
    }

    /// `true` when an existing document loaded cleanly without a `schema_version` field.
    pub fn was_legacy_unversioned(&self) -> bool {
        matches!(
            self.status,
            StoreLoadStatus::Loaded | StoreLoadStatus::RecoveredFromBackup { .. }
        ) && self.loaded_schema_version.is_none()
    }
}

/// Atomic, versioned, validating persistence store for a single JSON or TOML file.
pub struct Store<T> {
    path: PathBuf,
    format: StoreFormat,
    schema_version: u32,
    name: &'static str,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            format: self.format,
            schema_version: self.schema_version,
            name: self.name,
            _marker: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Store<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("format", &self.format)
            .field("schema_version", &self.schema_version)
            .field("name", &self.name)
            .finish()
    }
}

impl<T> PartialEq for Store<T> {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.format == other.format
            && self.schema_version == other.schema_version
            && self.name == other.name
    }
}

impl<T> Eq for Store<T> {}

impl<T> Store<T> {
    /// Creates a store for `path` with an explicit serialization format and supported schema version.
    pub fn new(path: impl Into<PathBuf>, format: StoreFormat, schema_version: u32) -> Self {
        Self {
            path: path.into(),
            format,
            schema_version: schema_version.max(1),
            name: "store",
            _marker: PhantomData,
        }
    }

    /// Creates a JSON-backed store at `path` with the given supported `schema_version`.
    pub fn json(path: impl Into<PathBuf>, schema_version: u32) -> Self {
        Self::new(path, StoreFormat::Json, schema_version)
    }

    /// Creates a TOML-backed store at `path` with the given supported `schema_version`.
    pub fn toml(path: impl Into<PathBuf>, schema_version: u32) -> Self {
        Self::new(path, StoreFormat::Toml, schema_version)
    }

    /// Sets the stable diagnostic name (e.g. `"config"`, `"shelf"`) included in `diag` events.
    pub fn with_name(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sibling `.bak` backup path preserving the last-known-good file across overwrites.
    pub fn backup_path(&self) -> PathBuf {
        sibling_with_suffix(&self.path, ".bak", "store")
    }

    pub const fn format(&self) -> StoreFormat {
        self.format
    }

    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }
}

impl<T> Store<T>
where
    T: DeserializeOwned,
{
    /// Decodes a document string, enforcing `schema_version` compatibility without touching disk.
    ///
    /// Legacy documents that omit `schema_version` decode cleanly with `loaded_schema_version = None`.
    /// Documents with `schema_version == 0` or `schema_version > self.schema_version` fail with
    /// [`StoreError::IncompatibleSchema`].
    pub fn decode_str(&self, raw: &str) -> Result<(T, Option<u32>, RawDocument), StoreError> {
        decode_document(raw, self.format, self.schema_version)
    }

    /// Strictly reads, checks schema version, deserializes, and validates the primary file.
    ///
    /// Does not quarantine corrupt files or fall back to `.bak` / default.
    pub fn load_strict_with(
        &self,
        mut validate: impl FnMut(&mut T) -> Vec<StoreRepair>,
    ) -> Result<(T, Vec<StoreRepair>, Option<u32>), StoreError> {
        self.load_strict_with_raw(|value, _raw| validate(value))
    }

    /// Strictly reads, checks schema version, deserializes, and validates using both the typed
    /// value and the raw parsed document.
    pub fn load_strict_with_raw(
        &self,
        mut validate: impl FnMut(&mut T, &RawDocument) -> Vec<StoreRepair>,
    ) -> Result<(T, Vec<StoreRepair>, Option<u32>), StoreError> {
        let (mut value, loaded_ver, raw_doc) = self.read_and_decode_file(&self.path)?;
        let repairs = validate(&mut value, &raw_doc);
        self.log_repairs(&repairs, &self.path);
        Ok((value, repairs, loaded_ver))
    }

    /// Strictly loads the primary file with no additional validation beyond schema/type checks.
    pub fn load_strict(&self) -> Result<T, StoreError> {
        let (value, _, _) = self.load_strict_with(|_| Vec::new())?;
        Ok(value)
    }

    /// Loads the primary file, quarantining corrupt/incompatible files, recovering from `.bak`
    /// when possible, and falling back to `T::default()` otherwise.
    pub fn load_or_default(
        &self,
        mut validate: impl FnMut(&mut T) -> Vec<StoreRepair>,
    ) -> LoadedStore<T>
    where
        T: Default,
    {
        self.load_or_default_with_raw(|value, _raw| validate(value))
    }

    /// Loads the primary file with a raw-aware validation hook, quarantining corrupt/incompatible
    /// files, recovering from `.bak` when possible, and falling back to `T::default()` otherwise.
    pub fn load_or_default_with_raw(
        &self,
        mut validate: impl FnMut(&mut T, &RawDocument) -> Vec<StoreRepair>,
    ) -> LoadedStore<T>
    where
        T: Default,
    {
        match self.read_and_decode_file(&self.path) {
            Ok((mut value, loaded_ver, raw_doc)) => {
                let repairs = validate(&mut value, &raw_doc);
                self.log_repairs(&repairs, &self.path);
                LoadedStore {
                    value,
                    status: StoreLoadStatus::Loaded,
                    loaded_schema_version: loaded_ver,
                    repairs,
                    quarantined: None,
                }
            }
            Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                self.recover_missing_primary(&mut validate)
            }
            Err(err) => {
                let reason = StoreLoadError::from_store_error(&err);
                let quarantined = self.quarantine_file(&self.path, reason);
                self.recover_after_corrupt_primary(reason, quarantined, &mut validate)
            }
        }
    }

    fn read_and_decode_file(
        &self,
        path: &Path,
    ) -> Result<(T, Option<u32>, RawDocument), StoreError> {
        let bytes = fs::read(path).map_err(|source| StoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let raw = String::from_utf8(bytes).map_err(|source| StoreError::InvalidUtf8 {
            path: path.to_path_buf(),
            source,
        })?;
        self.decode_str(&raw)
    }

    fn recover_missing_primary(
        &self,
        validate: &mut impl FnMut(&mut T, &RawDocument) -> Vec<StoreRepair>,
    ) -> LoadedStore<T>
    where
        T: Default,
    {
        let backup = self.backup_path();
        match self.read_and_decode_file(&backup) {
            Ok((mut value, loaded_ver, raw_doc)) => {
                let repairs = validate(&mut value, &raw_doc);
                self.log_repairs(&repairs, &backup);
                diag::event(Level::Warn, "store.recovered_from_backup")
                    .field("store", self.name)
                    .field("reason", "primary_missing")
                    .private("path", self.path.display().to_string())
                    .private("backup_path", backup.display().to_string())
                    .emit();
                LoadedStore {
                    value,
                    status: StoreLoadStatus::RecoveredFromBackup { reason: None },
                    loaded_schema_version: loaded_ver,
                    repairs,
                    quarantined: None,
                }
            }
            Err(StoreError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                LoadedStore {
                    value: T::default(),
                    status: StoreLoadStatus::Missing,
                    loaded_schema_version: None,
                    repairs: Vec::new(),
                    quarantined: None,
                }
            }
            Err(err) => {
                let reason = StoreLoadError::from_store_error(&err);
                let quarantined = self.quarantine_file(&backup, reason);
                LoadedStore {
                    value: T::default(),
                    status: StoreLoadStatus::RecoveredFromCorrupt { reason },
                    loaded_schema_version: None,
                    repairs: Vec::new(),
                    quarantined,
                }
            }
        }
    }

    fn recover_after_corrupt_primary(
        &self,
        reason: StoreLoadError,
        quarantined: Option<PathBuf>,
        validate: &mut impl FnMut(&mut T, &RawDocument) -> Vec<StoreRepair>,
    ) -> LoadedStore<T>
    where
        T: Default,
    {
        let backup = self.backup_path();
        if let Ok((mut value, loaded_ver, raw_doc)) = self.read_and_decode_file(&backup) {
            let repairs = validate(&mut value, &raw_doc);
            self.log_repairs(&repairs, &backup);
            diag::event(Level::Warn, "store.recovered_from_backup")
                .field("store", self.name)
                .field("reason", reason.kind())
                .private("path", self.path.display().to_string())
                .private("backup_path", backup.display().to_string())
                .emit();
            return LoadedStore {
                value,
                status: StoreLoadStatus::RecoveredFromBackup {
                    reason: Some(reason),
                },
                loaded_schema_version: loaded_ver,
                repairs,
                quarantined,
            };
        }

        LoadedStore {
            value: T::default(),
            status: StoreLoadStatus::RecoveredFromCorrupt { reason },
            loaded_schema_version: None,
            repairs: Vec::new(),
            quarantined,
        }
    }

    fn quarantine_file(&self, path: &Path, reason: StoreLoadError) -> Option<PathBuf> {
        let is_regular_file = fs::metadata(path).is_ok_and(|meta| meta.is_file());
        if !is_regular_file {
            let mut ev = diag::event(Level::Warn, "store.quarantine")
                .field("store", self.name)
                .field("reason", reason.kind())
                .field("preserved", false)
                .private("path", path.display().to_string());
            if let StoreLoadError::IncompatibleSchema { found, supported } = reason {
                ev = ev
                    .field("found_version", found)
                    .field("supported_version", supported);
            }
            ev.emit();
            return None;
        }

        match move_or_copy_to_quarantine(path) {
            Ok(quarantined_path) => {
                let mut ev = diag::event(Level::Warn, "store.quarantine")
                    .field("store", self.name)
                    .field("reason", reason.kind())
                    .field("preserved", true)
                    .private("path", path.display().to_string())
                    .private("quarantine_path", quarantined_path.display().to_string());
                if let StoreLoadError::IncompatibleSchema { found, supported } = reason {
                    ev = ev
                        .field("found_version", found)
                        .field("supported_version", supported);
                }
                ev.emit();
                Some(quarantined_path)
            }
            Err(err) => {
                diag::event(Level::Error, "store.quarantine_failed")
                    .field("store", self.name)
                    .field("reason", reason.kind())
                    .error(&err)
                    .emit();
                None
            }
        }
    }

    fn log_repairs(&self, repairs: &[StoreRepair], path: &Path) {
        for repair in repairs {
            diag::event(Level::Warn, "store.repaired")
                .field("store", self.name)
                .field("field", repair.field)
                .field("from", &repair.from)
                .field("to", &repair.to)
                .private("path", path.display().to_string())
                .emit();
        }
    }
}

impl<T> Store<T>
where
    T: Serialize + DeserializeOwned,
{
    /// Encodes `value` into the store's format with `schema_version` stamped at the top level.
    pub fn encode_to_string(&self, value: &T) -> Result<String, StoreError> {
        encode_document(value, self.format, self.schema_version)
    }

    /// Atomically persists `value` with sibling temp file + `fsync`, last-known-good `.bak`
    /// preservation, atomic `rename`, and best-effort parent directory sync.
    pub fn save(&self, value: &T) -> Result<(), StoreError> {
        let encoded = self.encode_to_string(value)?;
        let parent = parent_dir(&self.path);

        fs::create_dir_all(parent).map_err(|source| StoreError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let tmp_path = write_synced_temp(parent, &self.path, "tmp", encoded.as_bytes())?;

        // Preserve the existing primary file into `.bak` only when it is a regular file that
        // decodes cleanly as a compatible document (never overwrite a good backup with garbage).
        if fs::metadata(&self.path).is_ok_and(|meta| meta.is_file())
            && let Ok(existing_bytes) = fs::read(&self.path)
            && let Ok(existing_str) = std::str::from_utf8(&existing_bytes)
            && self.decode_str(existing_str).is_ok()
        {
            let backup_path = self.backup_path();
            match write_synced_temp(parent, &backup_path, "tmp", &existing_bytes) {
                Ok(bak_tmp) => {
                    if let Err(source) = fs::rename(&bak_tmp, &backup_path) {
                        fs::remove_file(&bak_tmp).ok();
                        let err = StoreError::Io {
                            path: backup_path,
                            source,
                        };
                        diag::event(Level::Warn, "store.backup_failed")
                            .field("store", self.name)
                            .error(&err)
                            .emit();
                    }
                }
                Err(err) => {
                    diag::event(Level::Warn, "store.backup_failed")
                        .field("store", self.name)
                        .error(&err)
                        .emit();
                }
            }
        }

        if let Err(source) = fs::rename(&tmp_path, &self.path) {
            fs::remove_file(&tmp_path).ok();
            return Err(StoreError::Io {
                path: self.path.clone(),
                source,
            });
        }

        sync_parent_dir(parent);
        Ok(())
    }
}

/// Configuration for [`AsyncStoreWriter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AsyncWriterConfig {
    /// Trailing debounce window to coalesce bursts of updates.
    pub debounce: Duration,
    /// Upper bound on how long continuous updates can defer a background write.
    pub max_coalesce: Duration,
    /// Bounded wait used during `Drop` to drain the final pending value before exit.
    pub shutdown_timeout: Duration,
}

impl Default for AsyncWriterConfig {
    fn default() -> Self {
        Self {
            debounce: DEFAULT_DEBOUNCE,
            max_coalesce: DEFAULT_MAX_COALESCE,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }
}

/// Observable persistence metrics for [`AsyncStoreWriter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SaveMetrics {
    /// Total updates submitted via `enqueue`.
    pub enqueued_count: u64,
    /// Total atomic disk writes completed successfully on the background worker thread.
    pub writes_completed: u64,
    /// Total background disk writes that returned an error.
    pub writes_failed: u64,
    /// Disk writes performed synchronously on the calling/main thread (always `0`).
    pub main_thread_saves: u64,
}

struct SharedState<T> {
    pending: Option<T>,
    enqueued_seq: u64,
    first_dirty_at: Option<Instant>,
    debounce_until: Option<Instant>,
    flush_target_seq: u64,
    completed_seq: u64,
    shutting_down: bool,
    exited: bool,
}

struct SharedWriter<T> {
    state: Mutex<SharedState<T>>,
    wake_worker: Condvar,
    wake_flushers: Condvar,
    enqueued_count: AtomicU64,
    writes_completed: AtomicU64,
    writes_failed: AtomicU64,
    main_thread_saves: AtomicU64,
}

/// Coalesced, non-blocking off-main-thread persistence writer backed by a [`Store`].
///
/// [`enqueue`](Self::enqueue) takes only a short mutex lock and never touches the filesystem.
/// Rapid bursts coalesce into a small number of atomic background writes with the latest value,
/// and [`flush`](Self::flush) / `Drop` synchronously drain the final value before shutdown.
pub struct AsyncStoreWriter<T: Send + 'static> {
    path: PathBuf,
    config: AsyncWriterConfig,
    shared: Arc<SharedWriter<T>>,
    worker: Mutex<Option<WorkerHandle>>,
}

/// Alias emphasizing the coalesced persistence role of [`AsyncStoreWriter`].
pub type CoalescedSaver<T> = AsyncStoreWriter<T>;

impl<T: Send + 'static> fmt::Debug for AsyncStoreWriter<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncStoreWriter")
            .field("path", &self.path)
            .field("config", &self.config)
            .field("metrics", &self.metrics())
            .finish()
    }
}

impl<T> AsyncStoreWriter<T>
where
    T: Serialize + DeserializeOwned + Send + 'static,
{
    /// Starts a background coalesced writer for `store` using [`AsyncWriterConfig::default()`].
    pub fn start(store: Store<T>) -> io::Result<Self> {
        Self::start_with_config(store, AsyncWriterConfig::default())
    }

    /// Starts a background coalesced writer for `store` with custom debounce/shutdown timings.
    pub fn start_with_config(store: Store<T>, config: AsyncWriterConfig) -> io::Result<Self> {
        let path = store.path().to_path_buf();
        let thread_name = format!("glance-store-{}", store.name());
        let shared = Arc::new(SharedWriter {
            state: Mutex::new(SharedState {
                pending: None,
                enqueued_seq: 0,
                first_dirty_at: None,
                debounce_until: None,
                flush_target_seq: 0,
                completed_seq: 0,
                shutting_down: false,
                exited: false,
            }),
            wake_worker: Condvar::new(),
            wake_flushers: Condvar::new(),
            enqueued_count: AtomicU64::new(0),
            writes_completed: AtomicU64::new(0),
            writes_failed: AtomicU64::new(0),
            main_thread_saves: AtomicU64::new(0),
        });

        let worker_shared = Arc::clone(&shared);
        let handle = WorkerHandle::spawn(WorkerConfig::new(thread_name), move |_token| {
            run_writer_loop(store, worker_shared, config)
        })?;

        Ok(Self {
            path,
            config,
            shared,
            worker: Mutex::new(Some(handle)),
        })
    }
}

impl<T: Send + 'static> AsyncStoreWriter<T> {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Schedules `value` for background persistence, coalescing with any pending update.
    ///
    /// Never performs disk I/O or `fsync` on the calling thread.
    pub fn enqueue(&self, value: T) {
        let now = Instant::now();
        let mut state = lock_unpoisoned(&self.shared.state);
        if state.shutting_down {
            return;
        }
        let was_empty = state.pending.is_none();
        state.enqueued_seq = state.enqueued_seq.saturating_add(1);
        state.pending = Some(value);
        let first_dirty = *state.first_dirty_at.get_or_insert(now);
        let max_deadline = first_dirty + self.config.max_coalesce.max(self.config.debounce);
        let trailing = now + self.config.debounce;
        state.debounce_until = Some(trailing.min(max_deadline));
        self.shared.enqueued_count.fetch_add(1, Ordering::Relaxed);
        if was_empty {
            self.shared.wake_worker.notify_one();
        }
    }

    /// Wakes the background writer immediately (bypassing the debounce window) and waits up to
    /// `timeout` for every update enqueued so far to finish writing.
    ///
    /// Returns `true` if all updates up to this point have finished writing before `timeout`.
    pub fn flush(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock_unpoisoned(&self.shared.state);
        let target = state.enqueued_seq;
        if state.completed_seq >= target {
            return true;
        }
        if target > state.flush_target_seq {
            state.flush_target_seq = target;
        }
        self.shared.wake_worker.notify_one();

        while state.completed_seq < target && !state.exited && !self.worker_is_finished() {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(10));
            let (guard, _) = wait_timeout_unpoisoned(&self.shared.wake_flushers, state, remaining);
            state = guard;
        }

        state.completed_seq >= target
    }

    /// `true` when the writer thread has exited (cleanly or via a contained panic) or was
    /// already stopped, so `flush`/`shutdown` never wait out their timeout for a dead worker.
    fn worker_is_finished(&self) -> bool {
        lock_unpoisoned(&self.worker)
            .as_ref()
            .is_none_or(|handle| handle.is_finished())
    }

    /// Returns a snapshot of coalescing and persistence counters.
    pub fn metrics(&self) -> SaveMetrics {
        SaveMetrics {
            enqueued_count: self.shared.enqueued_count.load(Ordering::Relaxed),
            writes_completed: self.shared.writes_completed.load(Ordering::Relaxed),
            writes_failed: self.shared.writes_failed.load(Ordering::Relaxed),
            main_thread_saves: self.shared.main_thread_saves.load(Ordering::Relaxed),
        }
    }

    /// Signals shutdown, drains any pending value up to `timeout`, and joins the worker if it
    /// finishes within `timeout` (detaching otherwise so shutdown stays bounded).
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let exited = {
            let mut state = lock_unpoisoned(&self.shared.state);
            state.shutting_down = true;
            state.flush_target_seq = state.flush_target_seq.max(state.enqueued_seq);
            self.shared.wake_worker.notify_one();

            while !state.exited && !self.worker_is_finished() {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(10));
                let (guard, _) =
                    wait_timeout_unpoisoned(&self.shared.wake_flushers, state, remaining);
                state = guard;
            }
            state.exited
        };

        if let Some(mut handle) = lock_unpoisoned(&self.worker).take() {
            // Bounded: joins at once when the drain (or a contained panic) already
            // finished the worker, otherwise detaches after the grace instead of
            // joining a stuck save indefinitely.
            let _ = handle.stop(Duration::from_millis(50));
        }
        exited
    }
}

impl<T: Send + 'static> Drop for AsyncStoreWriter<T> {
    fn drop(&mut self) {
        let _draining_finished = self.shutdown(self.config.shutdown_timeout);
    }
}

fn run_writer_loop<T>(store: Store<T>, shared: Arc<SharedWriter<T>>, config: AsyncWriterConfig)
where
    T: Serialize + DeserializeOwned + Send + 'static,
{
    let mut state = lock_unpoisoned(&shared.state);
    loop {
        while state.pending.is_none() && !state.shutting_down {
            state = wait_unpoisoned(&shared.wake_worker, state);
        }

        if state.pending.is_none() && state.shutting_down {
            state.exited = true;
            shared.wake_flushers.notify_all();
            return;
        }

        let must_write_now = state.shutting_down
            || state.flush_target_seq >= state.enqueued_seq
            || config.debounce.is_zero();

        if !must_write_now && let Some(deadline) = state.debounce_until {
            let now = Instant::now();
            if now < deadline {
                let remaining = deadline.saturating_duration_since(now);
                let (guard, _) = wait_timeout_unpoisoned(&shared.wake_worker, state, remaining);
                state = guard;
                continue;
            }
        }

        let Some(value) = state.pending.take() else {
            continue;
        };
        let seq = state.enqueued_seq;
        state.first_dirty_at = None;
        state.debounce_until = None;
        drop(state);

        match store.save(&value) {
            Ok(()) => {
                shared.writes_completed.fetch_add(1, Ordering::Relaxed);
            }
            Err(err) => {
                shared.writes_failed.fetch_add(1, Ordering::Relaxed);
                diag::event(Level::Error, "store.save_failed")
                    .field("store", store.name())
                    .error(&err)
                    .emit();
            }
        }

        state = lock_unpoisoned(&shared.state);
        if seq > state.completed_seq {
            state.completed_seq = seq;
        }
        shared.wake_flushers.notify_all();
    }
}

fn decode_document<T: DeserializeOwned>(
    raw: &str,
    format: StoreFormat,
    supported_version: u32,
) -> Result<(T, Option<u32>, RawDocument), StoreError> {
    match format {
        StoreFormat::Json => {
            let value: serde_json::Value =
                serde_json::from_str(raw).map_err(StoreError::ParseJson)?;
            let loaded_ver = inspect_json_schema_version(&value, supported_version)?;
            let parsed: T = serde_json::from_value(value.clone()).map_err(StoreError::ParseJson)?;
            Ok((parsed, loaded_ver, RawDocument::Json(value)))
        }
        StoreFormat::Toml => {
            let value: toml::Value = toml::from_str(raw).map_err(StoreError::ParseToml)?;
            let loaded_ver = inspect_toml_schema_version(&value, supported_version)?;
            let parsed: T = toml::from_str(raw).map_err(StoreError::ParseToml)?;
            Ok((parsed, loaded_ver, RawDocument::Toml(value)))
        }
    }
}

fn encode_document<T: Serialize>(
    value: &T,
    format: StoreFormat,
    schema_version: u32,
) -> Result<String, StoreError> {
    match format {
        StoreFormat::Json => {
            let mut json = serde_json::to_value(value).map_err(StoreError::SerializeJson)?;
            if let Some(obj) = json.as_object_mut() {
                obj.insert(
                    String::from("schema_version"),
                    serde_json::Value::from(schema_version),
                );
            }
            serde_json::to_string_pretty(&json).map_err(StoreError::SerializeJson)
        }
        StoreFormat::Toml => {
            let encoded = toml::to_string_pretty(value).map_err(StoreError::SerializeToml)?;
            if let Ok(mut parsed) = toml::from_str::<toml::Value>(&encoded)
                && let Some(table) = parsed.as_table_mut()
            {
                let already_current = table
                    .get("schema_version")
                    .and_then(toml::Value::as_integer)
                    == Some(i64::from(schema_version));
                if already_current {
                    return Ok(encoded);
                }
                table.insert(
                    String::from("schema_version"),
                    toml::Value::Integer(i64::from(schema_version)),
                );
                return toml::to_string_pretty(&parsed).map_err(StoreError::SerializeToml);
            }
            Ok(encoded)
        }
    }
}

fn inspect_json_schema_version(
    value: &serde_json::Value,
    supported: u32,
) -> Result<Option<u32>, StoreError> {
    let Some(raw_ver) = value.as_object().and_then(|obj| obj.get("schema_version")) else {
        return Ok(None);
    };
    let Some(num) = raw_ver.as_u64() else {
        // Trigger a serde_json type error for non-unsigned-integer schema_version values.
        let err = serde_json::from_value::<u32>(raw_ver.clone())
            .err()
            .unwrap_or_else(|| serde::de::Error::custom("invalid schema_version"));
        return Err(StoreError::ParseJson(err));
    };
    let found = u32::try_from(num).unwrap_or(u32::MAX);
    if found == 0 || found > supported {
        return Err(StoreError::IncompatibleSchema { found, supported });
    }
    Ok(Some(found))
}

fn inspect_toml_schema_version(
    value: &toml::Value,
    supported: u32,
) -> Result<Option<u32>, StoreError> {
    let Some(raw_ver) = value
        .as_table()
        .and_then(|table| table.get("schema_version"))
    else {
        return Ok(None);
    };
    let Some(num) = raw_ver.as_integer() else {
        let err = toml::from_str::<SchemaVersionOnly>("schema_version = \"invalid\"")
            .err()
            .unwrap_or_else(|| serde::de::Error::custom("invalid schema_version"));
        return Err(StoreError::ParseToml(err));
    };
    if num <= 0 {
        return Err(StoreError::IncompatibleSchema {
            found: 0,
            supported,
        });
    }
    let found = u32::try_from(num).unwrap_or(u32::MAX);
    if found > supported {
        return Err(StoreError::IncompatibleSchema { found, supported });
    }
    Ok(Some(found))
}

#[derive(serde::Deserialize)]
struct SchemaVersionOnly {
    #[allow(dead_code)]
    schema_version: u32,
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn sibling_with_suffix(path: &Path, suffix: &str, fallback_name: &str) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(fallback_name);
    path.with_file_name(format!("{file_name}{suffix}"))
}

fn write_synced_temp(
    parent: &Path,
    target: &Path,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, StoreError> {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("store");

    // A crashed process can leave its synced temp file behind, and a later process may
    // reuse the pid; skip any occupied names instead of failing the save.
    let mut last_error = None;
    for _attempt in 0..64 {
        let seq = STORE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.{ext}", std::process::id()));
        let write_result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        match write_result {
            Ok(()) => return Ok(tmp_path),
            Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {
                last_error = Some(source);
            }
            Err(source) => {
                fs::remove_file(&tmp_path).ok();
                return Err(StoreError::Io {
                    path: tmp_path,
                    source,
                });
            }
        }
    }
    Err(StoreError::Io {
        path: parent.to_path_buf(),
        source: last_error.unwrap_or_else(|| io::Error::other("no free store temp file name")),
    })
}

fn move_or_copy_to_quarantine(path: &Path) -> Result<PathBuf, StoreError> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("store");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let mut last_error = None;
    for attempt in 0..100u32 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("-{attempt}")
        };
        let candidate = path.with_file_name(format!("{file_name}.corrupt-{stamp}{suffix}"));
        if candidate.exists() {
            continue;
        }
        match fs::rename(path, &candidate) {
            Ok(()) => {
                sync_parent_dir(parent_dir(path));
                return Ok(candidate);
            }
            Err(err) => last_error = Some(err),
        }
        if fs::copy(path, &candidate).is_ok() {
            sync_parent_dir(parent_dir(path));
            return Ok(candidate);
        }
    }
    Err(StoreError::Io {
        path: path.to_path_buf(),
        source: last_error
            .unwrap_or_else(|| io::Error::other("no free corrupt-quarantine file name")),
    })
}

fn sync_parent_dir(parent: &Path) {
    if let Ok(dir) = File::open(parent) {
        dir.sync_all().ok();
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn wait_unpoisoned<'a, T>(condvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    condvar
        .wait(guard)
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn wait_timeout_unpoisoned<'a, T>(
    condvar: &Condvar,
    guard: MutexGuard<'a, T>,
    timeout: Duration,
) -> (MutexGuard<'a, T>, std::sync::WaitTimeoutResult) {
    condvar
        .wait_timeout(guard, timeout)
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{STORE_TMP_SEQ, Store};
    use serde::{Deserialize, Serialize};
    use std::fs;
    use std::sync::atomic::Ordering;

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct TinyDoc {
        count: u32,
    }

    /// A crashed process can leave its synced temp file behind; a later process that
    /// reuses the pid must skip those names instead of failing its first save.
    #[test]
    fn save_retries_past_stale_temp_files_left_by_a_crashed_process() {
        let dir =
            std::env::temp_dir().join(format!("glance-store-stale-tmp-{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).expect("create dir");
        let target = dir.join("doc.json");
        let base = 900_000_000u64;
        STORE_TMP_SEQ.store(base, Ordering::Relaxed);
        for seq in base..base + 4 {
            let stale = dir.join(format!(".doc.json.{}.{seq}.tmp", std::process::id()));
            fs::write(&stale, b"stale").expect("plant stale temp");
        }

        let store = Store::<TinyDoc>::json(&target, 1).with_name("sample_stale_tmp");
        store
            .save(&TinyDoc { count: 7 })
            .expect("save must skip stale temp files");
        assert_eq!(
            store.load_strict().expect("load saved doc"),
            TinyDoc { count: 7 }
        );
        for seq in base..base + 4 {
            assert!(
                dir.join(format!(".doc.json.{}.{seq}.tmp", std::process::id()))
                    .exists(),
                "planted stale temp {seq} is not ours to delete"
            );
        }
        drop(fs::remove_dir_all(&dir));
    }
}
