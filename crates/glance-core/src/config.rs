use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::data_root::{DataRoot, DataRootError};
use crate::machine::NotchConfig;
use crate::motion::{MotionSpec, MotionSpeed};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    Io { path: PathBuf, source: io::Error },
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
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
            Self::Parse(err) => write!(f, "failed to parse Glance config TOML: {err}"),
            Self::Serialize(err) => write!(f, "failed to serialize Glance config TOML: {err}"),
        }
    }
}

impl crate::diag::ErrorSummary for ConfigError {
    fn kind(&self) -> &'static str {
        match self {
            Self::MissingHomeDir => "missing_home",
            Self::DataRoot(_) => "data_root",
            Self::Io { .. } => "io",
            Self::Parse(_) => "parse",
            Self::Serialize(_) => "serialize",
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
            Self::Io { path, .. } => Some(path),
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
            Self::Parse(err) => Some(err),
            Self::Serialize(err) => Some(err),
        }
    }
}

/// Typed persistent user preferences for Glance v1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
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
        toml::to_string_pretty(self).map_err(ConfigError::Serialize)
    }

    /// Parses a TOML configuration document, filling any omitted fields with safe defaults.
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        toml::from_str(raw).map_err(ConfigError::Parse)
    }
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
}

impl crate::diag::ErrorSummary for ConfigLoadError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Io(_) => "io",
            Self::Parse => "parse",
        }
    }

    fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io(kind) => Some(*kind),
            Self::Parse => None,
        }
    }
}

/// Outcome of loading Glance's persistent configuration from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigLoadStatus {
    /// Existing file parsed cleanly.
    Loaded,
    /// Config file does not exist yet (first launch); using defaults.
    Missing,
    /// Existing file was unreadable or malformed TOML; fell back to defaults.
    RecoveredFromCorrupt { reason: ConfigLoadError },
}

/// Loaded configuration paired with its [`ConfigLoadStatus`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub status: ConfigLoadStatus,
}

/// Atomic TOML persistence store for [`AppConfig`].
///
/// Writes go to a unique sibling temporary file in the same directory, fsync, and then
/// atomically `rename` onto the target path so crashes or abrupt termination never leave
/// a truncated `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Opens a store at the running identity's [`DataRoot`] configuration path.
    pub fn default_location() -> Result<Self, ConfigError> {
        default_config_path().map(Self::new)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads and parses the config file strictly without fallback.
    pub fn load(&self) -> Result<AppConfig, ConfigError> {
        let raw = fs::read_to_string(&self.path).map_err(|source| ConfigError::Io {
            path: self.path.clone(),
            source,
        })?;
        AppConfig::from_toml_str(&raw)
    }

    /// Loads configuration from disk, falling back cleanly to [`AppConfig::default()`] on
    /// first launch (missing file) or corrupt/unreadable files.
    pub fn load_or_default(&self) -> LoadedConfig {
        match fs::read_to_string(&self.path) {
            Ok(raw) => match AppConfig::from_toml_str(&raw) {
                Ok(config) => LoadedConfig {
                    config,
                    status: ConfigLoadStatus::Loaded,
                },
                Err(_) => LoadedConfig {
                    config: AppConfig::default(),
                    status: ConfigLoadStatus::RecoveredFromCorrupt {
                        reason: ConfigLoadError::Parse,
                    },
                },
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => LoadedConfig {
                config: AppConfig::default(),
                status: ConfigLoadStatus::Missing,
            },
            Err(err) => LoadedConfig {
                config: AppConfig::default(),
                status: ConfigLoadStatus::RecoveredFromCorrupt {
                    reason: ConfigLoadError::Io(err.kind()),
                },
            },
        }
    }

    /// Atomically persists `config` as TOML via sibling temp file + `sync_all` + `rename`.
    pub fn save(&self, config: &AppConfig) -> Result<(), ConfigError> {
        let encoded = config.to_toml_string()?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml");
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

        let write_result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            file.write_all(encoded.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(source) = write_result {
            drop(fs::remove_file(&tmp_path));
            return Err(ConfigError::Io {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, &self.path) {
            drop(fs::remove_file(&tmp_path));
            return Err(ConfigError::Io {
                path: self.path.clone(),
                source,
            });
        }

        Ok(())
    }
}
