use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::data_root::{DataRoot, DataRootError};
use crate::machine::NotchConfig;
use crate::motion::{MOTION_SPEED_MAX, MOTION_SPEED_MIN, MotionSpec, MotionSpeed};
use crate::store::{
    AsyncStoreWriter, AsyncWriterConfig, LoadedStore, RawDocument, SaveMetrics, Store, StoreError,
    StoreLoadError, StoreLoadStatus, StoreRepair,
};

/// Current persisted schema version for `config.toml`.
///
/// Legacy v1.3.x files without `schema_version` load cleanly and upgrade to this version on save.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Minimum supported hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MIN: u64 = 0;
/// Maximum supported hover-to-expand delay in milliseconds.
pub const HOVER_DELAY_MS_MAX: u64 = 600;

/// Minimum supported leave-to-collapse grace period in milliseconds.
pub const LEAVE_DELAY_MS_MIN: u64 = 0;
/// Maximum supported leave-to-collapse grace period in milliseconds.
pub const LEAVE_DELAY_MS_MAX: u64 = 2_000;

/// Minimum supported Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MIN: u64 = 15;
/// Maximum supported Deep Dormant quiet window in seconds.
pub const DEEP_DORMANT_SECS_MAX: u64 = 300;

const fn default_config_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

/// Policy controlling when Glance auto-hides its closed live-activity pill on displays
/// showing full-screen content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenAutoHide {
    /// Never auto-hide during full-screen playback or applications.
    Never,
    /// Auto-hide only when the active now-playing media app is full-screen.
    NowPlayingOnly,
    /// Auto-hide whenever any application is full-screen on the active display.
    #[default]
    AnyApp,
}

/// How the closed notch presents live music.
///
/// `Full` is the shipped compact pill: synth bars plus the elapsed/duration clock on the left
/// wing and album art with title/artist on the right. `Minimal` keeps only the synth bars and
/// the album art in tighter wings. `None` never shows an automatic music pill; a battery alert
/// is unaffected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactPillLayout {
    /// The full compact pill (bars + clock + artwork + title/artist).
    #[default]
    Full,
    /// Tight symmetric wings: bars on the left, album cover on the right.
    Minimal,
    /// No automatic music pill.
    None,
}

/// Errors returned when loading, parsing, serializing, or persisting Glance configuration.
#[derive(Debug)]
pub enum ConfigError {
    MissingHomeDir,
    DataRoot(DataRootError),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    InvalidUtf8 {
        path: PathBuf,
        source: std::string::FromUtf8Error,
    },
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
    IncompatibleSchema {
        found: u32,
        supported: u32,
    },
}

impl From<StoreError> for ConfigError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Io { path, source } => Self::Io { path, source },
            StoreError::InvalidUtf8 { path, source } => Self::InvalidUtf8 { path, source },
            StoreError::ParseToml(err) => Self::Parse(err),
            StoreError::SerializeToml(err) => Self::Serialize(err),
            StoreError::IncompatibleSchema { found, supported } => {
                Self::IncompatibleSchema { found, supported }
            }
            StoreError::ParseJson(err) => Self::Io {
                path: PathBuf::new(),
                source: io::Error::new(io::ErrorKind::InvalidData, err),
            },
            StoreError::SerializeJson(err) => Self::Io {
                path: PathBuf::new(),
                source: io::Error::new(io::ErrorKind::InvalidData, err),
            },
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingHomeDir => {
                write!(
                    f,
                    "HOME environment variable is unset; cannot locate config"
                )
            }
            Self::DataRoot(err) => write!(f, "cannot locate Glance config: {err}"),
            Self::Io { path, source } => {
                write!(f, "config I/O error at {}: {source}", path.display())
            }
            Self::InvalidUtf8 { path, source } => {
                write!(
                    f,
                    "config file {} is not valid UTF-8: {source}",
                    path.display()
                )
            }
            Self::Parse(err) => write!(f, "failed to parse Glance config TOML: {err}"),
            Self::Serialize(err) => write!(f, "failed to serialize Glance config TOML: {err}"),
            Self::IncompatibleSchema { found, supported } => write!(
                f,
                "incompatible Glance config schema_version {found} (supported: 1..={supported})"
            ),
        }
    }
}

impl crate::diag::ErrorSummary for ConfigError {
    fn kind(&self) -> &'static str {
        match self {
            Self::MissingHomeDir => "missing_home",
            Self::DataRoot(_) => "data_root",
            Self::Io { .. } => "io",
            Self::InvalidUtf8 { .. } => "invalid_utf8",
            Self::Parse(_) => "parse",
            Self::Serialize(_) => "serialize",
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

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MissingHomeDir => None,
            Self::DataRoot(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::InvalidUtf8 { source, .. } => Some(source),
            Self::Parse(err) => Some(err),
            Self::Serialize(err) => Some(err),
            Self::IncompatibleSchema { .. } => None,
        }
    }
}

/// Typed persistent user preferences for Glance v1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Persisted schema version (`1` for v1.x; omitted in legacy v1.3.x files).
    #[serde(default = "default_config_schema_version")]
    pub schema_version: u32,
    /// Delay in milliseconds before hovering the closed notch expands it.
    pub hover_delay_ms: u64,
    /// Grace period in milliseconds after pointer leaves the expanded notch before collapsing.
    pub leave_delay_ms: u64,
    /// Quiet duration in seconds before entering Deep Dormant mode.
    pub deep_dormant_secs: u64,
    /// Whether the native macOS menu bar status item is displayed.
    pub show_menu_bar_icon: bool,
    /// Whether Glance's overlay is excluded from macOS screen capture and screenshots.
    pub exclude_from_capture: bool,
    /// Persistent ColorSync UUID of the user's preferred display (`None` = primary display).
    pub preferred_display_uuid: Option<String>,
    /// Automatically follow the active/fallback display if the preferred display disconnects.
    pub auto_switch_display: bool,
    /// Full-screen auto-hide behavior for the closed live-activity pill.
    pub fullscreen_auto_hide: FullscreenAutoHide,
    /// Opt-in flag enabling lazy EventKit Calendar & Reminders loading.
    pub calendar_enabled: bool,
    /// Optional allow-list of EventKit calendar identifiers (empty = all user calendars).
    pub selected_calendar_ids: Vec<String>,
    /// Whether the lazy Browser & System Media helper is enabled.
    pub universal_media_remote: bool,
    /// Animation-speed multiplier shared by every Glance surface (`0.5×`–`2.0×`).
    pub motion_speed: MotionSpeed,
    /// How the closed notch presents live music.
    #[serde(default)]
    pub compact_pill_layout: CompactPillLayout,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            hover_delay_ms: 100,
            leave_delay_ms: 300,
            deep_dormant_secs: 60,
            show_menu_bar_icon: true,
            exclude_from_capture: false,
            preferred_display_uuid: None,
            auto_switch_display: true,
            fullscreen_auto_hide: FullscreenAutoHide::AnyApp,
            calendar_enabled: false,
            selected_calendar_ids: Vec::new(),
            universal_media_remote: true,
            motion_speed: MotionSpeed::DEFAULT,
            compact_pill_layout: CompactPillLayout::Full,
        }
    }
}

impl AppConfig {
    /// Clamps every bounded preference into its supported range and normalizes empty strings,
    /// returning every repair performed.
    pub fn validate_in_place(&mut self) -> Vec<StoreRepair> {
        let mut repairs = Vec::new();
        if self.schema_version == 0 || self.schema_version > CONFIG_SCHEMA_VERSION {
            let old = self.schema_version;
            self.schema_version = CONFIG_SCHEMA_VERSION;
            repairs.push(StoreRepair::new("schema_version", old, self.schema_version));
        }

        let clamped_hover = self
            .hover_delay_ms
            .clamp(HOVER_DELAY_MS_MIN, HOVER_DELAY_MS_MAX);
        if clamped_hover != self.hover_delay_ms {
            repairs.push(StoreRepair::new(
                "hover_delay_ms",
                self.hover_delay_ms,
                clamped_hover,
            ));
            self.hover_delay_ms = clamped_hover;
        }

        let clamped_leave = self
            .leave_delay_ms
            .clamp(LEAVE_DELAY_MS_MIN, LEAVE_DELAY_MS_MAX);
        if clamped_leave != self.leave_delay_ms {
            repairs.push(StoreRepair::new(
                "leave_delay_ms",
                self.leave_delay_ms,
                clamped_leave,
            ));
            self.leave_delay_ms = clamped_leave;
        }

        let clamped_deep = self
            .deep_dormant_secs
            .clamp(DEEP_DORMANT_SECS_MIN, DEEP_DORMANT_SECS_MAX);
        if clamped_deep != self.deep_dormant_secs {
            repairs.push(StoreRepair::new(
                "deep_dormant_secs",
                self.deep_dormant_secs,
                clamped_deep,
            ));
            self.deep_dormant_secs = clamped_deep;
        }

        if let Some(ref uuid) = self.preferred_display_uuid
            && uuid.trim().is_empty()
        {
            self.preferred_display_uuid = None;
            repairs.push(StoreRepair::new("preferred_display_uuid", "empty", "none"));
        }

        if !self.selected_calendar_ids.is_empty() {
            let original_len = self.selected_calendar_ids.len();
            let mut normalized = Vec::with_capacity(original_len);
            for id in self.selected_calendar_ids.drain(..) {
                let trimmed = id.trim();
                if !trimmed.is_empty()
                    && !normalized
                        .iter()
                        .any(|existing: &String| existing == trimmed)
                {
                    normalized.push(trimmed.to_owned());
                }
            }
            if normalized.len() != original_len {
                repairs.push(StoreRepair::new(
                    "selected_calendar_ids",
                    original_len,
                    normalized.len(),
                ));
            }
            self.selected_calendar_ids = normalized;
        }

        repairs
    }

    /// Returns a validated/clamped copy of this configuration along with any repairs performed.
    pub fn validated(mut self) -> (Self, Vec<StoreRepair>) {
        let repairs = self.validate_in_place();
        (self, repairs)
    }

    /// Derives the pure notch hover/leave/dormancy timing configuration from these preferences.
    pub const fn notch_config(&self) -> NotchConfig {
        NotchConfig {
            hover_delay: Duration::from_millis(self.hover_delay_ms),
            leave_delay: Duration::from_millis(self.leave_delay_ms),
            deep_dormant_timeout: self.deep_dormant_timeout(),
            // Product policy: full-screen auto-hide hides the automatic pill only; a deliberate
            // hover still opens the notch. Flip this one flag to keep a parked cursor quiet.
            hover_wake_in_fullscreen: true,
        }
    }

    /// The shared motion language for this animation-speed preference.
    pub fn motion_spec(&self) -> MotionSpec {
        MotionSpec::from_speed(self.motion_speed)
    }

    /// The shared motion language for this preference after Reduce Motion is applied.
    pub fn motion_spec_for(&self, reduced_motion: bool) -> MotionSpec {
        MotionSpec::resolved(self.motion_speed, reduced_motion)
    }

    /// Returns the configured Deep Dormant quiet window as a [`Duration`].
    pub const fn deep_dormant_timeout(&self) -> Duration {
        Duration::from_secs(self.deep_dormant_secs)
    }

    /// Serializes this configuration into a pretty human-readable TOML document.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        let store = Store::<Self>::toml("config.toml", CONFIG_SCHEMA_VERSION);
        store.encode_to_string(self).map_err(ConfigError::from)
    }

    /// Parses a TOML configuration document, enforcing `schema_version` compatibility, filling
    /// omitted fields with defaults, and clamping bounded values into their supported ranges.
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let (config, _repairs) = Self::from_toml_str_validated(raw)?;
        Ok(config)
    }

    /// Parses and validates a TOML configuration document, returning both the clamped config and
    /// any repairs performed.
    pub fn from_toml_str_validated(raw: &str) -> Result<(Self, Vec<StoreRepair>), ConfigError> {
        let store = Store::<Self>::toml("config.toml", CONFIG_SCHEMA_VERSION);
        let (mut config, _loaded_ver, raw_doc) =
            store.decode_str(raw).map_err(ConfigError::from)?;
        let repairs = validate_raw_config(&mut config, &raw_doc);
        Ok((config, repairs))
    }
}

fn validate_raw_config(config: &mut AppConfig, raw: &RawDocument) -> Vec<StoreRepair> {
    let mut repairs = config.validate_in_place();
    if let Some(raw_speed) = raw.get_f64("motion_speed") {
        let min = f64::from(MOTION_SPEED_MIN);
        let max = f64::from(MOTION_SPEED_MAX);
        if !raw_speed.is_finite() || raw_speed < min || raw_speed > max {
            let from = if raw_speed.is_finite() {
                format!("{raw_speed}")
            } else {
                String::from("non_finite")
            };
            repairs.push(StoreRepair::new(
                "motion_speed",
                from,
                format!("{}", config.motion_speed.get()),
            ));
        }
    }
    repairs
}

impl From<&AppConfig> for NotchConfig {
    fn from(config: &AppConfig) -> Self {
        config.notch_config()
    }
}

/// Computes Glance's macOS Application Support configuration path under `home`:
/// `<home>/Library/Application Support/Glance/config.toml`.
pub fn config_path_for_home(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("Glance")
        .join("config.toml")
}

/// Resolves the configuration path for the running identity.
///
/// The production bundle keeps `~/Library/Application Support/Glance/config.toml`; dev bundles
/// and harnesses resolve through [`DataRoot`] so they can never write the production file.
pub fn default_config_path() -> Result<PathBuf, ConfigError> {
    DataRoot::resolve()
        .map(|root| root.config_path())
        .map_err(ConfigError::DataRoot)
}

/// Why a stored config could not be used. Deliberately carries no error text: an I/O
/// message can name a personal path and a TOML message can quote config values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigLoadError {
    Io(io::ErrorKind),
    Parse,
    IncompatibleSchema { found: u32, supported: u32 },
}

impl From<StoreLoadError> for ConfigLoadError {
    fn from(err: StoreLoadError) -> Self {
        match err {
            StoreLoadError::Io(kind) => Self::Io(kind),
            StoreLoadError::InvalidUtf8 | StoreLoadError::Parse => Self::Parse,
            StoreLoadError::IncompatibleSchema { found, supported } => {
                Self::IncompatibleSchema { found, supported }
            }
        }
    }
}

impl crate::diag::ErrorSummary for ConfigLoadError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::Parse => "parse",
            Self::IncompatibleSchema { .. } => "incompatible_schema",
        }
    }

    fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(kind) => Some(*kind),
            Self::Parse | Self::IncompatibleSchema { .. } => None,
        }
    }
}

/// Outcome of loading Glance's persistent configuration from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigLoadStatus {
    /// Existing file parsed cleanly (any out-of-range fields were clamped and logged).
    Loaded,
    /// Config file does not exist yet (first launch); using defaults.
    Missing,
    /// Primary file was missing or unusable; recovered from its `.bak` backup.
    RecoveredFromBackup { reason: Option<ConfigLoadError> },
    /// Existing file was unreadable, malformed, or schema-incompatible; fell back to defaults.
    RecoveredFromCorrupt { reason: ConfigLoadError },
}

/// Loaded configuration paired with its [`ConfigLoadStatus`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub status: ConfigLoadStatus,
}

/// Atomic, versioned, validating TOML persistence store for [`AppConfig`], backed by [`Store`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigStore {
    inner: Store<AppConfig>,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            inner: Store::toml(path, CONFIG_SCHEMA_VERSION).with_name("config"),
        }
    }

    /// Opens a store at the running identity's [`DataRoot`] configuration path.
    pub fn default_location() -> Result<Self, ConfigError> {
        default_config_path().map(Self::new)
    }

    pub fn path(&self) -> &Path {
        self.inner.path()
    }

    /// Sibling `.bak` backup path preserving the last-known-good `config.toml`.
    pub fn backup_path(&self) -> PathBuf {
        self.inner.backup_path()
    }

    /// Reads, checks schema version, parses, and validates/clamps the config file strictly
    /// without fallback or quarantine.
    pub fn load(&self) -> Result<AppConfig, ConfigError> {
        let (config, _repairs, _ver) = self
            .inner
            .load_strict_with_raw(validate_raw_config)
            .map_err(ConfigError::from)?;
        Ok(config)
    }

    /// Loads configuration with full diagnostics: quarantine path, backup recovery, schema version
    /// metadata, and every bounded-value repair performed.
    pub fn load_detailed(&self) -> LoadedStore<AppConfig> {
        self.inner.load_or_default_with_raw(validate_raw_config)
    }

    /// Loads configuration from disk, quarantining unreadable/corrupt/incompatible files,
    /// recovering from `.bak` when available, clamping out-of-range fields, and falling back
    /// cleanly to [`AppConfig::default()`].
    pub fn load_or_default(&self) -> LoadedConfig {
        let detailed = self.load_detailed();
        let status = match detailed.status {
            StoreLoadStatus::Loaded => ConfigLoadStatus::Loaded,
            StoreLoadStatus::Missing => ConfigLoadStatus::Missing,
            StoreLoadStatus::RecoveredFromBackup { reason } => {
                ConfigLoadStatus::RecoveredFromBackup {
                    reason: reason.map(ConfigLoadError::from),
                }
            }
            StoreLoadStatus::RecoveredFromCorrupt { reason } => {
                ConfigLoadStatus::RecoveredFromCorrupt {
                    reason: ConfigLoadError::from(reason),
                }
            }
        };
        LoadedConfig {
            config: detailed.value,
            status,
        }
    }

    /// Atomically persists `config` as TOML via sibling temp file + `sync_all` + last-known-good
    /// `.bak` + `rename` + best-effort parent directory sync.
    pub fn save(&self, config: &AppConfig) -> Result<(), ConfigError> {
        self.inner.save(config).map_err(ConfigError::from)
    }

    /// Starts a coalesced off-main-thread [`ConfigSaver`] for this store.
    pub fn saver(&self) -> io::Result<ConfigSaver> {
        ConfigSaver::new(self.clone())
    }

    /// Starts a coalesced off-main-thread [`ConfigSaver`] with custom debounce/shutdown timings.
    pub fn saver_with_config(&self, config: AsyncWriterConfig) -> io::Result<ConfigSaver> {
        ConfigSaver::with_config(self.clone(), config)
    }
}

/// Coalesced, non-blocking off-main-thread saver for [`AppConfig`].
///
/// Rapid Settings changes (such as dragging the hover-delay slider across detents) coalesce into
/// a single atomic background write with zero caller-thread disk I/O or `fsync`. Calling
/// [`flush`](Self::flush) or dropping the saver drains the latest value before process exit.
#[derive(Debug)]
pub struct ConfigSaver {
    writer: AsyncStoreWriter<AppConfig>,
}

impl ConfigSaver {
    /// Starts a background saver with default coalescing timings.
    pub fn new(store: ConfigStore) -> io::Result<Self> {
        Self::with_config(store, AsyncWriterConfig::default())
    }

    /// Starts a background saver with custom coalescing and shutdown timings.
    pub fn with_config(store: ConfigStore, config: AsyncWriterConfig) -> io::Result<Self> {
        let writer = AsyncStoreWriter::start_with_config(store.inner, config)?;
        Ok(Self { writer })
    }

    pub fn path(&self) -> &Path {
        self.writer.path()
    }

    /// Schedules `config` to be persisted off the calling thread (non-blocking, last-write-wins).
    pub fn enqueue(&self, config: AppConfig) {
        self.writer.enqueue(config);
    }

    /// Immediately wakes the background writer and waits up to `timeout` for every enqueued config
    /// so far to finish writing.
    pub fn flush(&self, timeout: Duration) -> bool {
        self.writer.flush(timeout)
    }

    /// Signals shutdown, drains any pending config up to `timeout`, and joins the worker when done.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        self.writer.shutdown(timeout)
    }

    /// Returns coalescing and write counters (including `main_thread_saves == 0`).
    pub fn metrics(&self) -> SaveMetrics {
        self.writer.metrics()
    }
}
