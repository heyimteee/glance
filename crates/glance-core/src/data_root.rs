//! Single source of truth for every directory Glance reads or writes.
//!
//! The data location is derived from the bundle identity:
//!
//! - the shipped bundle (`com.heyimteee.glance`) keeps the historical
//!   `~/Library/Application Support/Glance` directory, so existing user data continues to work;
//! - every other bundle id (`.dev`, `.dev.gate`, `.dev.probe`, …) gets its own folder under
//!   `~/Library/Application Support`, named after the bundle id;
//! - an unbundled test binary (no bundle identity) gets `Glance Dev`, never the production
//!   directory;
//! - `GLANCE_DATA_DIR` is an explicit override. Harnesses, gates and live tests set it to a
//!   fresh temporary directory and refuse to run otherwise.
//!
//! All app-owned paths (config, shelf, Drop Cache, logs) are derived from one [`DataRoot`], so a
//! new persistent path cannot silently bypass the isolation rule.

use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// Bundle identifier of the shipped, user-facing Glance app.
pub const PRODUCTION_BUNDLE_ID: &str = "com.heyimteee.glance";
/// Historical production data folder (must never change for existing users).
pub const PRODUCTION_FOLDER: &str = "Glance";
/// Folder used by unbundled binaries and tests that have no bundle identity.
pub const UNBUNDLED_FOLDER: &str = "Glance Dev";
/// Explicit data-root override. Every harness/gate/live test sets this to a temporary dir.
pub const DATA_DIR_ENV: &str = "GLANCE_DATA_DIR";

static PROCESS_BUNDLE_ID: OnceLock<String> = OnceLock::new();

/// Where the resolved data root came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRootOrigin {
    /// `GLANCE_DATA_DIR` was set explicitly.
    ExplicitOverride,
    /// A bundle identity selected the folder.
    BundleIdentity,
    /// No bundle identity (unbundled binary/test); uses [`UNBUNDLED_FOLDER`].
    UnbundledDev,
}

/// Errors returned while resolving the process data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataRootError {
    /// `HOME` is unavailable, so no per-user Application Support location exists.
    MissingHomeDir,
    /// `GLANCE_DATA_DIR` was set to an empty value.
    EmptyOverride,
    /// `GLANCE_DATA_DIR` was set to a relative path.
    RelativeOverride,
    /// A non-production identity tried to point its data root at the production directory.
    ProductionOverride { bundle_id: String },
}

impl fmt::Display for DataRootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingHomeDir => {
                write!(
                    f,
                    "HOME environment variable is unset; cannot locate Glance data"
                )
            }
            Self::EmptyOverride => {
                write!(
                    f,
                    "{DATA_DIR_ENV} is set but empty; use a fresh temporary directory"
                )
            }
            Self::RelativeOverride => write!(
                f,
                "{DATA_DIR_ENV} must be an absolute path; use a fresh temporary directory"
            ),
            Self::ProductionOverride { bundle_id } => write!(
                f,
                "refusing to run bundle {bundle_id} against the production Glance data directory; \
                 set {DATA_DIR_ENV} to a fresh temporary directory"
            ),
        }
    }
}

impl std::error::Error for DataRootError {}

/// The resolved app-owned data directory and every path derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRoot {
    root: PathBuf,
    bundle_id: Option<String>,
    origin: DataRootOrigin,
}

impl DataRoot {
    /// Records the identity of the running bundle (call once at process startup).
    ///
    /// Returns `false` when an identity was already recorded or the id is empty. Ignoring a later
    /// call keeps the first identity authoritative for the process lifetime.
    pub fn set_process_bundle_id(id: impl Into<String>) -> bool {
        let id = id.into();
        if id.trim().is_empty() {
            return false;
        }
        PROCESS_BUNDLE_ID.set(id).is_ok()
    }

    /// The production data directory for `home`: `<home>/Library/Application Support/Glance`.
    pub fn production_dir(home: &Path) -> PathBuf {
        application_support(home).join(PRODUCTION_FOLDER)
    }

    /// Resolves a data root from a home directory and optional bundle identity.
    ///
    /// Production keeps the historical folder; every other identity gets its own folder;
    /// `None` falls back to [`UNBUNDLED_FOLDER`]. This function is pure and is the seam every
    /// isolation test uses.
    pub fn for_bundle(home: &Path, bundle_id: Option<&str>) -> Self {
        match bundle_id.filter(|id| !id.trim().is_empty()) {
            Some(id) if id == PRODUCTION_BUNDLE_ID => Self {
                root: Self::production_dir(home),
                bundle_id: Some(id.to_string()),
                origin: DataRootOrigin::BundleIdentity,
            },
            Some(id) => Self {
                root: application_support(home).join(folder_for_bundle_id(id)),
                bundle_id: Some(id.to_string()),
                origin: DataRootOrigin::BundleIdentity,
            },
            None => Self {
                root: application_support(home).join(UNBUNDLED_FOLDER),
                bundle_id: None,
                origin: DataRootOrigin::UnbundledDev,
            },
        }
    }

    /// A root at an explicit directory (used by `GLANCE_DATA_DIR` and direct harness setups).
    pub fn explicit(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            root: dir,
            bundle_id: PROCESS_BUNDLE_ID.get().cloned(),
            origin: DataRootOrigin::ExplicitOverride,
        }
    }

    /// Resolves a root from explicit inputs without touching process-global state.
    ///
    /// A non-production identity may not point at (or under) the production data directory;
    /// that is the invariant that keeps a `.dev` build from rewriting the user's config.
    pub fn resolve_from(
        home: &Path,
        bundle_id: Option<&str>,
        explicit: Option<&Path>,
    ) -> Result<Self, DataRootError> {
        let bundle_id = bundle_id.filter(|id| !id.trim().is_empty());
        if let Some(dir) = explicit {
            if dir.as_os_str().is_empty() {
                return Err(DataRootError::EmptyOverride);
            }
            if !dir.is_absolute() {
                return Err(DataRootError::RelativeOverride);
            }
            let dir = normalize_lexical(dir);
            let production = Self::production_dir(home);
            if bundle_id != Some(PRODUCTION_BUNDLE_ID) && path_is_within(&dir, &production) {
                return Err(DataRootError::ProductionOverride {
                    bundle_id: bundle_id.unwrap_or(UNBUNDLED_FOLDER).to_string(),
                });
            }
            return Ok(Self {
                root: dir,
                bundle_id: bundle_id.map(str::to_string),
                origin: DataRootOrigin::ExplicitOverride,
            });
        }
        Ok(Self::for_bundle(home, bundle_id))
    }

    /// Resolves the running process's data root.
    ///
    /// Precedence: `GLANCE_DATA_DIR` (explicit) > recorded bundle identity > unbundled folder.
    pub fn resolve() -> Result<Self, DataRootError> {
        let home = current_home()?;
        let explicit = match std::env::var_os(DATA_DIR_ENV) {
            Some(value) if value.is_empty() => return Err(DataRootError::EmptyOverride),
            Some(value) => Some(PathBuf::from(value)),
            None => None,
        };
        Self::resolve_from(
            &home,
            PROCESS_BUNDLE_ID.get().map(String::as_str),
            explicit.as_deref(),
        )
    }

    /// The app-owned data directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The bundle identity that selected this root, when known.
    pub fn bundle_id(&self) -> Option<&str> {
        self.bundle_id.as_deref()
    }

    /// How this root was selected.
    pub fn origin(&self) -> DataRootOrigin {
        self.origin
    }

    /// `true` when this root is the shipped app's data directory.
    pub fn is_production(&self) -> bool {
        match self.origin {
            DataRootOrigin::ExplicitOverride => current_home()
                .map(|home| path_is_within(&self.root, &Self::production_dir(&home)))
                .unwrap_or(false),
            DataRootOrigin::BundleIdentity | DataRootOrigin::UnbundledDev => {
                self.bundle_id.as_deref() == Some(PRODUCTION_BUNDLE_ID)
            }
        }
    }

    /// Persistent typed configuration file.
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// Persistent Shelf document.
    pub fn shelf_path(&self) -> PathBuf {
        self.root.join("shelf.json")
    }

    /// App-owned drop/paste materialization cache (includes `Exports/`).
    pub fn drop_cache_dir(&self) -> PathBuf {
        self.root.join("Drop Cache")
    }

    /// App-owned diagnostics directory.
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("Logs")
    }

    /// A named file under [`Self::logs_dir`].
    pub fn log_file(&self, name: &str) -> PathBuf {
        self.logs_dir().join(name)
    }
}

/// `true` when `path` is (or is inside) the production data directory for the current `HOME`.
pub fn is_production_data_dir(path: &Path) -> bool {
    current_home()
        .map(|home| path_is_within(path, &DataRoot::production_dir(&home)))
        .unwrap_or(false)
}

fn current_home() -> Result<PathBuf, DataRootError> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or(DataRootError::MissingHomeDir)
}

fn application_support(home: &Path) -> PathBuf {
    home.join("Library").join("Application Support")
}

/// Canonicalizes the nearest existing ancestor and re-appends the missing suffix.
///
/// `fs::canonicalize` fails when the leaf does not exist yet, which let a nonexistent path
/// under a symlinked production ancestor slip past the containment check. Walking up to the
/// first real directory resolves the symlink while preserving the not-yet-created tail.
fn canonicalize_nearest_existing(path: &Path) -> Option<PathBuf> {
    let normalized = normalize_lexical(path);
    let mut missing = Vec::new();
    let mut cursor = normalized.as_path();
    loop {
        if let Ok(canonical) = fs::canonicalize(cursor) {
            let mut resolved = canonical;
            for component in missing.iter().rev() {
                resolved.push(component);
            }
            return Some(resolved);
        }
        let name = cursor.file_name()?.to_os_string();
        missing.push(name);
        cursor = cursor.parent()?;
    }
}

/// Lexical containment, plus a canonical check when both paths exist (symlink-safe).
fn path_is_within(path: &Path, parent: &Path) -> bool {
    let path = normalize_lexical(path);
    let parent = normalize_lexical(parent);
    if path == parent || path.starts_with(&parent) {
        return true;
    }
    match (
        canonicalize_nearest_existing(&path),
        canonicalize_nearest_existing(&parent),
    ) {
        (Some(path), Some(parent)) => path == parent || path.starts_with(&parent),
        _ => false,
    }
}

/// Resolves `.`/`..` components without touching the filesystem.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// A single, filesystem-safe folder name for a bundle id.
///
/// Keeps ASCII letters, digits, `-`, `_` and `.`; replaces everything else (including path
/// separators) with `_`; strips leading/trailing dots so `.`/`..` can never become a path
/// component. An id that sanitizes to nothing gets the unbundled folder.
fn folder_for_bundle_id(bundle_id: &str) -> String {
    let mut folder = String::with_capacity(bundle_id.len());
    for ch in bundle_id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            folder.push(ch);
        } else {
            folder.push('_');
        }
    }
    let folder = folder.trim_matches('.').to_string();
    let folder = if folder.eq_ignore_ascii_case(PRODUCTION_FOLDER)
        || folder.eq_ignore_ascii_case(UNBUNDLED_FOLDER)
    {
        format!("{UNBUNDLED_FOLDER} ({folder})")
    } else {
        folder
    };
    if folder.is_empty() {
        UNBUNDLED_FOLDER.to_string()
    } else {
        folder
    }
}
