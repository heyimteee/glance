//! Pure File Shelf domain model, atomic bookmark persistence (`shelf.json`),
//! and strict 16-item LRU thumbnail cache (`<= 96×96×4` per entry, `<= 576 KiB` cap).
//!
//! Zero OS or AppKit dependencies; macOS bookmark creation/resolution and QuickLook
//! thumbnail generation plug cleanly across the `PlatformBridge` seam.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rune_core::machine::Effects;
use serde::{Deserialize, Serialize};

use crate::platform::PlatformCommand;

static SHELF_ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Number of shelf file cards displayed per horizontal tray page inside the expanded notch.
pub const SHELF_PAGE_SIZE: usize = 4;

/// Strict maximum number of cached QuickLook thumbnails kept in memory simultaneously.
pub const THUMBNAIL_MAX_ENTRIES: usize = 16;

/// Strict maximum width or height (pixels) for any cached thumbnail.
pub const THUMBNAIL_MAX_DIMENSION: u32 = 96;

/// Maximum resident RGBA8 byte size of a single `96×96` thumbnail (`36 KiB`).
pub const THUMBNAIL_MAX_ENTRY_BYTES: usize =
    (THUMBNAIL_MAX_DIMENSION as usize) * (THUMBNAIL_MAX_DIMENSION as usize) * 4;

/// Hard upper bound on total resident thumbnail bytes (`16 × 36 KiB = 576 KiB`).
pub const THUMBNAIL_MAX_TOTAL_BYTES: usize = THUMBNAIL_MAX_ENTRIES * THUMBNAIL_MAX_ENTRY_BYTES;

const SHELF_SCHEMA_VERSION: u32 = 1;

/// Broad file category derived from directory status and extension, used for crisp
/// compile-time static vector fallback icons while thumbnails load or when unavailable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShelfFileCategory {
    Folder,
    Image,
    Document,
    Audio,
    Video,
    Archive,
    Code,
    #[default]
    Other,
}

impl ShelfFileCategory {
    /// Classifies a path by directory flag and lowercase extension.
    pub fn classify(is_dir: bool, ext: Option<&str>) -> Self {
        if is_dir {
            return Self::Folder;
        }
        match ext {
            Some(
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "svg" | "tiff" | "tif"
                | "bmp" | "ico" | "avif" | "psd" | "raw",
            ) => Self::Image,
            Some(
                "pdf" | "doc" | "docx" | "pages" | "rtf" | "txt" | "md" | "markdown" | "xls"
                | "xlsx" | "numbers" | "csv" | "ppt" | "pptx" | "key" | "epub",
            ) => Self::Document,
            Some("mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "aiff" | "opus") => Self::Audio,
            Some("mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "gifv") => Self::Video,
            Some("zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "dmg" | "pkg") => {
                Self::Archive
            }
            Some(
                "rs" | "swift" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "c" | "cc" | "cpp"
                | "h" | "hpp" | "m" | "mm" | "json" | "toml" | "yaml" | "yml" | "xml" | "html"
                | "css" | "sh" | "zsh" | "sql" | "metal",
            ) => Self::Code,
            _ => Self::Other,
        }
    }
}

/// Persisted metadata for a single file staged on Glance's File Shelf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfItem {
    /// Stable deterministic identifier safe for Rune element keys (`16`-char lowercase hex).
    pub id: String,
    /// Human-readable file or folder name shown beneath the thumbnail.
    pub display_name: String,
    /// Normalized or resolved filesystem path.
    pub path: PathBuf,
    /// Optional base64-encoded macOS security-scoped `NSURL` bookmark payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark_b64: Option<String>,
    /// File size in bytes (`0` for folders or when unknown).
    #[serde(default)]
    pub file_size: u64,
    /// Coarse file category driving static vector fallback glyphs and accent tints.
    #[serde(default)]
    pub category: ShelfFileCategory,
    /// Optional lowercase file extension without leading dot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    /// Whether this entry represents a directory/package.
    #[serde(default)]
    pub is_dir: bool,
    /// Unix epoch timestamp (seconds) when the item was staged.
    #[serde(default)]
    pub added_epoch_secs: u64,
}

impl ShelfItem {
    /// Constructs a [`ShelfItem`] purely from a filesystem path without blocking I/O.
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::from_path_with_meta(path, 0, false, None)
    }

    /// Constructs a [`ShelfItem`] from a path along with resolved metadata and optional bookmark.
    pub fn from_path_with_meta(
        path: impl AsRef<Path>,
        file_size: u64,
        is_dir: bool,
        bookmark_bytes: Option<&[u8]>,
    ) -> Self {
        let normalized = normalize_path(path.as_ref());
        let id = stable_path_id(&normalized);
        let display_name = display_name_for_path(&normalized);
        let extension = if is_dir {
            None
        } else {
            normalized
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| !e.is_empty())
        };
        let category = ShelfFileCategory::classify(is_dir, extension.as_deref());
        let bookmark_b64 = bookmark_bytes.filter(|b| !b.is_empty()).map(encode_base64);

        Self {
            id,
            display_name,
            path: normalized,
            bookmark_b64,
            file_size: if is_dir { 0 } else { file_size },
            category,
            extension,
            is_dir,
            added_epoch_secs: 0,
        }
    }

    /// Returns the normalized path identity string used to deduplicate staged files.
    pub fn identity_key(&self) -> String {
        normalize_path(&self.path).to_string_lossy().into_owned()
    }

    /// Decodes the persisted base64 security-scoped bookmark payload, if present and valid.
    pub fn bookmark_bytes(&self) -> Option<Vec<u8>> {
        self.bookmark_b64.as_deref().and_then(decode_base64)
    }

    /// Encodes and stores optional raw security-scoped bookmark bytes as base64.
    pub fn set_bookmark_bytes(&mut self, bytes: Option<&[u8]>) {
        self.bookmark_b64 = bytes.filter(|b| !b.is_empty()).map(encode_base64);
    }

    /// Updates path, display name, extension, category, size, and optional bookmark in-place
    /// while preserving `self.id` unless `update_id` is requested.
    pub fn apply_resolved_metadata(
        &mut self,
        resolved_path: PathBuf,
        bookmark_bytes: Option<Vec<u8>>,
        file_size: u64,
        is_dir: bool,
    ) {
        let normalized = normalize_path(&resolved_path);
        self.display_name = display_name_for_path(&normalized);
        self.path = normalized;
        self.is_dir = is_dir;
        self.file_size = if is_dir { 0 } else { file_size };
        self.extension = if is_dir {
            None
        } else {
            self.path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| !e.is_empty())
        };
        self.category = ShelfFileCategory::classify(is_dir, self.extension.as_deref());
        if let Some(bytes) = bookmark_bytes {
            self.set_bookmark_bytes(Some(&bytes));
        }
    }

    /// Formats a compact human-readable size or type subtitle for shelf cards.
    pub fn subtitle_label(&self) -> String {
        if self.is_dir {
            return String::from("Folder");
        }
        if self.file_size == 0 {
            return self
                .extension
                .as_deref()
                .map(str::to_ascii_uppercase)
                .unwrap_or_else(|| String::from("File"));
        }
        format_byte_size(self.file_size)
    }
}

/// Formats a byte count using compact macOS-style decimal units (`B`, `KB`, `MB`, `GB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;

    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        let kb = bytes as f64 / KB;
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{:.0} KB", kb)
        }
    } else if bytes < 1_000_000_000 {
        let mb = bytes as f64 / MB;
        if mb < 10.0 {
            format!("{mb:.1} MB")
        } else {
            format!("{:.0} MB", mb)
        }
    } else {
        let gb = bytes as f64 / GB;
        format!("{gb:.1} GB")
    }
}

/// Lexically normalizes a filesystem path (resolving `.` / `..` segments without touching disk).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

/// Deterministic 64-bit FNV-1a lowercase hex identifier for a normalized path.
pub fn stable_path_id(path: &Path) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let normalized = normalize_path(path);
    let mut hash = FNV_OFFSET;
    for byte in normalized.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

fn display_name_for_path(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Errors returned when locating, parsing, serializing, or atomically writing `shelf.json`.
#[derive(Debug)]
pub enum ShelfError {
    MissingHomeDir,
    Io { path: PathBuf, source: io::Error },
    Json(serde_json::Error),
}

impl fmt::Display for ShelfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingHomeDir => {
                write!(
                    f,
                    "HOME environment variable is unset; cannot locate shelf.json"
                )
            }
            Self::Io { path, source } => {
                write!(f, "shelf I/O error at {}: {source}", path.display())
            }
            Self::Json(err) => write!(f, "shelf JSON error: {err}"),
        }
    }
}

impl std::error::Error for ShelfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MissingHomeDir => None,
            Self::Io { source, .. } => Some(source),
            Self::Json(err) => Some(err),
        }
    }
}

/// Computes Glance's macOS Application Support shelf path under `home`:
/// `<home>/Library/Application Support/Glance/shelf.json`.
pub fn shelf_path_for_home(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("Glance")
        .join("shelf.json")
}

/// Resolves the default user shelf path (`~/Library/Application Support/Glance/shelf.json`).
pub fn default_shelf_path() -> Result<PathBuf, ShelfError> {
    let home = std::env::var_os("HOME").ok_or(ShelfError::MissingHomeDir)?;
    Ok(shelf_path_for_home(Path::new(&home)))
}

/// Outcome of loading `shelf.json` from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfLoadStatus {
    /// Existing `shelf.json` parsed cleanly.
    Loaded,
    /// `shelf.json` does not exist yet (first launch); starting empty.
    Missing,
    /// Existing file was unreadable or malformed JSON; recovered to an empty shelf.
    RecoveredFromCorrupt { reason: String },
}

/// Loaded shelf items paired with their [`ShelfLoadStatus`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedShelf {
    pub items: Vec<ShelfItem>,
    pub status: ShelfLoadStatus,
}

/// Result of validating one persisted [`ShelfItem`] during startup (via macOS security-scoped
/// bookmark resolution or filesystem existence check).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BookmarkValidation {
    /// Bookmark / path resolved cleanly and still exists on disk.
    Valid {
        resolved_path: PathBuf,
        file_size: u64,
        is_dir: bool,
    },
    /// Bookmark was stale (or newly created) and resolved to a live file; persist refreshed bytes.
    Refreshed {
        resolved_path: PathBuf,
        bookmark_bytes: Vec<u8>,
        file_size: u64,
        is_dir: bool,
    },
    /// Target file was deleted or bookmark could not be resolved; prune on startup.
    Invalid,
}

/// Startup validation summary produced by [`ShelfStore::load_and_validate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedShelf {
    pub items: Vec<ShelfItem>,
    pub status: ShelfLoadStatus,
    pub pruned_count: usize,
    pub refreshed_count: usize,
    /// `true` when items were pruned, deduplicated, or refreshed and `shelf.json` should be rewritten.
    pub dirty: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ShelfDocument {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default)]
    items: Vec<ShelfItem>,
}

const fn default_schema_version() -> u32 {
    SHELF_SCHEMA_VERSION
}

/// Atomic JSON persistence store for staged [`ShelfItem`] bookmarks (`shelf.json`).
///
/// Writes to a unique sibling temporary file in the same directory, calls `sync_all`,
/// and atomically `rename`s onto the target path so crashes never truncate `shelf.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfStore {
    path: PathBuf,
}

impl ShelfStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Opens a store pointing at `~/Library/Application Support/Glance/shelf.json`.
    pub fn default_location() -> Result<Self, ShelfError> {
        default_shelf_path().map(Self::new)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads and parses `shelf.json` strictly without fallback.
    pub fn load(&self) -> Result<Vec<ShelfItem>, ShelfError> {
        let raw = fs::read_to_string(&self.path).map_err(|source| ShelfError::Io {
            path: self.path.clone(),
            source,
        })?;
        let doc: ShelfDocument = serde_json::from_str(&raw).map_err(ShelfError::Json)?;
        Ok(doc.items)
    }

    /// Loads `shelf.json`, recovering cleanly to an empty shelf on first launch or corrupt JSON.
    pub fn load_or_empty(&self) -> LoadedShelf {
        match fs::read_to_string(&self.path) {
            Ok(raw) => match serde_json::from_str::<ShelfDocument>(&raw) {
                Ok(doc) => LoadedShelf {
                    items: doc.items,
                    status: ShelfLoadStatus::Loaded,
                },
                Err(err) => LoadedShelf {
                    items: Vec::new(),
                    status: ShelfLoadStatus::RecoveredFromCorrupt {
                        reason: err.to_string(),
                    },
                },
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => LoadedShelf {
                items: Vec::new(),
                status: ShelfLoadStatus::Missing,
            },
            Err(err) => LoadedShelf {
                items: Vec::new(),
                status: ShelfLoadStatus::RecoveredFromCorrupt {
                    reason: err.to_string(),
                },
            },
        }
    }

    /// Loads `shelf.json` and validates every item using `validator` (e.g., macOS security-scoped
    /// bookmark resolution), pruning deleted/invalid items, refreshing stale bookmarks, and
    /// deduplicating entries that resolve to the same canonical path.
    pub fn load_and_validate(
        &self,
        mut validator: impl FnMut(&ShelfItem) -> BookmarkValidation,
    ) -> ValidatedShelf {
        let loaded = self.load_or_empty();
        let mut items = Vec::with_capacity(loaded.items.len());
        let mut seen = HashSet::with_capacity(loaded.items.len());
        let mut pruned_count = 0usize;
        let mut refreshed_count = 0usize;
        let mut dirty = false;

        for mut item in loaded.items {
            match validator(&item) {
                BookmarkValidation::Valid {
                    resolved_path,
                    file_size,
                    is_dir,
                } => {
                    let prev_path = item.path.clone();
                    let prev_size = item.file_size;
                    let prev_dir = item.is_dir;
                    item.apply_resolved_metadata(resolved_path, None, file_size, is_dir);
                    let key = item.identity_key();
                    if seen.insert(key) {
                        if item.path != prev_path
                            || item.file_size != prev_size
                            || item.is_dir != prev_dir
                        {
                            dirty = true;
                        }
                        items.push(item);
                    } else {
                        pruned_count += 1;
                        dirty = true;
                    }
                }
                BookmarkValidation::Refreshed {
                    resolved_path,
                    bookmark_bytes,
                    file_size,
                    is_dir,
                } => {
                    item.apply_resolved_metadata(
                        resolved_path,
                        Some(bookmark_bytes),
                        file_size,
                        is_dir,
                    );
                    let key = item.identity_key();
                    if seen.insert(key) {
                        refreshed_count += 1;
                        dirty = true;
                        items.push(item);
                    } else {
                        pruned_count += 1;
                        dirty = true;
                    }
                }
                BookmarkValidation::Invalid => {
                    pruned_count += 1;
                    dirty = true;
                }
            }
        }

        ValidatedShelf {
            items,
            status: loaded.status,
            pruned_count,
            refreshed_count,
            dirty,
        }
    }

    /// Convenience pure-filesystem startup validator that checks `fs::metadata` & canonicalization.
    pub fn load_and_prune_existing(&self) -> ValidatedShelf {
        self.load_and_validate(|item| match fs::metadata(&item.path) {
            Ok(meta) => {
                let resolved_path =
                    fs::canonicalize(&item.path).unwrap_or_else(|_| normalize_path(&item.path));
                BookmarkValidation::Valid {
                    resolved_path,
                    file_size: if meta.is_dir() { 0 } else { meta.len() },
                    is_dir: meta.is_dir(),
                }
            }
            Err(_) => BookmarkValidation::Invalid,
        })
    }

    /// Atomically persists `items` as pretty JSON via sibling temp file + `sync_all` + `rename`.
    pub fn save(&self, items: &[ShelfItem]) -> Result<(), ShelfError> {
        let doc = ShelfDocument {
            version: SHELF_SCHEMA_VERSION,
            items: items.to_vec(),
        };
        let encoded = serde_json::to_string_pretty(&doc).map_err(ShelfError::Json)?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        fs::create_dir_all(parent).map_err(|source| ShelfError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("shelf.json");
        let seq = SHELF_ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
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
            return Err(ShelfError::Io {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, &self.path) {
            drop(fs::remove_file(&tmp_path));
            return Err(ShelfError::Io {
                path: self.path.clone(),
                source,
            });
        }

        Ok(())
    }
}

/// Bounded straight-alpha sRGB RGBA8 thumbnail image (`1..=96` px per side, `<= 36 KiB`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbnailImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl ThumbnailImage {
    /// Validates and constructs a [`ThumbnailImage`] strictly within `<= 96×96` RGBA8 bounds.
    pub fn try_new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        if width == 0
            || height == 0
            || width > THUMBNAIL_MAX_DIMENSION
            || height > THUMBNAIL_MAX_DIMENSION
        {
            return None;
        }
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if rgba.len() != expected || expected > THUMBNAIL_MAX_ENTRY_BYTES {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }

    /// Validates an RGBA8 buffer and, if either dimension exceeds `96 px`, downscales it
    /// preserving aspect ratio so the returned [`ThumbnailImage`] is guaranteed `<= 96×96`.
    pub fn from_rgba_clamped(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if rgba.len() != expected {
            return None;
        }
        if width <= THUMBNAIL_MAX_DIMENSION && height <= THUMBNAIL_MAX_DIMENSION {
            return Self::try_new(width, height, rgba);
        }

        let (dst_w, dst_h) = clamped_thumbnail_dimensions(width, height, THUMBNAIL_MAX_DIMENSION);
        let scaled = downscale_rgba_box(width, height, &rgba, dst_w, dst_h);
        Self::try_new(dst_w, dst_h, scaled)
    }

    pub const fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Computes aspect-preserving target dimensions clamped to `<= max_dim` on both axes.
pub fn clamped_thumbnail_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let max_dim = max_dim.max(1);
    if width == 0 || height == 0 {
        return (1, 1);
    }
    if width <= max_dim && height <= max_dim {
        return (width, height);
    }
    if width >= height {
        let dst_w = max_dim;
        let dst_h = (((u64::from(height) * u64::from(max_dim)) + u64::from(width) / 2)
            / u64::from(width))
        .clamp(1, u64::from(max_dim)) as u32;
        (dst_w, dst_h)
    } else {
        let dst_h = max_dim;
        let dst_w = (((u64::from(width) * u64::from(max_dim)) + u64::from(height) / 2)
            / u64::from(height))
        .clamp(1, u64::from(max_dim)) as u32;
        (dst_w, dst_h)
    }
}

fn downscale_rgba_box(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let y0 = (dy * sh) / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = (dx * sw) / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut r_sum = 0u64;
            let mut g_sum = 0u64;
            let mut b_sum = 0u64;
            let mut a_sum = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row_off = sy * sw * 4;
                for sx in x0..x1 {
                    let off = row_off + sx * 4;
                    r_sum += u64::from(src[off]);
                    g_sum += u64::from(src[off + 1]);
                    b_sum += u64::from(src[off + 2]);
                    a_sum += u64::from(src[off + 3]);
                    count += 1;
                }
            }
            let half = count / 2;
            let out_off = (dy * dw + dx) * 4;
            dst[out_off] = ((r_sum + half) / count) as u8;
            dst[out_off + 1] = ((g_sum + half) / count) as u8;
            dst[out_off + 2] = ((b_sum + half) / count) as u8;
            dst[out_off + 3] = ((a_sum + half) / count) as u8;
        }
    }

    dst
}

/// Converts premultiplied RGBA8 pixels (e.g., from CoreGraphics `CGBitmapContext` with
/// `kCGImageAlphaPremultipliedLast`) in-place to straight-alpha RGBA8 expected by Rune `Pixels`.
pub fn unpremultiply_rgba_in_place(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a_u16 = u16::from(a);
            let half = a_u16 / 2;
            px[0] = ((u16::from(px[0]) * 255 + half) / a_u16).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + half) / a_u16).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + half) / a_u16).min(255) as u8;
        }
    }
}

/// Strict bounded LRU thumbnail cache enforcing `<= 16` entries, `<= 96×96` RGBA8 pixels
/// per entry, and `<= 576 KiB` total resident bytes, with 100% flush on `DeepDormant`.
///
/// Entries are kept in MRU-at-back / LRU-at-front order inside a compact `VecDeque`
/// (zero hash-table overhead for `N <= 16`).
#[derive(Clone, Debug)]
pub struct ThumbnailCache {
    capacity: usize,
    entries: VecDeque<(String, ThumbnailImage)>,
    total_bytes: usize,
}

impl Default for ThumbnailCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ThumbnailCache {
    pub fn new() -> Self {
        Self::with_capacity(THUMBNAIL_MAX_ENTRIES)
    }

    /// Creates a cache bounded to `capacity.clamp(1, THUMBNAIL_MAX_ENTRIES)` entries.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(1, THUMBNAIL_MAX_ENTRIES),
            entries: VecDeque::new(),
            total_bytes: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total resident RGBA8 bytes currently retained across all cached thumbnails.
    /// Ready for direct reporting into `procwatch::Gauge` (Ticket #11).
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub const fn max_bytes(&self) -> usize {
        self.capacity * THUMBNAIL_MAX_ENTRY_BYTES
    }

    /// Non-mutating lookup suitable for pure `view(&state)` rendering.
    pub fn peek(&self, id: &str) -> Option<&ThumbnailImage> {
        self.entries
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, img)| img)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == id)
    }

    /// Looks up `id` and promotes it to most-recently-used position.
    pub fn get(&mut self, id: &str) -> Option<&ThumbnailImage> {
        let idx = self.entries.iter().position(|(k, _)| k == id)?;
        if idx + 1 != self.entries.len()
            && let Some(entry) = self.entries.remove(idx)
        {
            self.entries.push_back(entry);
        }
        self.entries.back().map(|(_, img)| img)
    }

    /// Inserts or updates a thumbnail, promoting `id` to MRU and evicting the least-recently-used
    /// entry if already at capacity. Returns the evicted entry's key, if any.
    pub fn insert(&mut self, id: String, image: ThumbnailImage) -> Option<String> {
        let incoming_bytes = image.byte_len();

        if let Some(idx) = self.entries.iter().position(|(k, _)| k == &id)
            && let Some((_, old)) = self.entries.remove(idx)
        {
            self.total_bytes = self.total_bytes.saturating_sub(old.byte_len());
            self.entries.push_back((id, image));
            self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
            return None;
        }

        let evicted = if self.entries.len() >= self.capacity {
            self.entries.pop_front().map(|(old_id, old_img)| {
                self.total_bytes = self.total_bytes.saturating_sub(old_img.byte_len());
                old_id
            })
        } else {
            None
        };

        self.entries.push_back((id, image));
        self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
        evicted
    }

    /// Removes one cached thumbnail by `id`, immediately releasing its RGBA buffer.
    pub fn remove(&mut self, id: &str) -> Option<ThumbnailImage> {
        let idx = self.entries.iter().position(|(k, _)| k == id)?;
        let (_, img) = self.entries.remove(idx)?;
        self.total_bytes = self.total_bytes.saturating_sub(img.byte_len());
        Some(img)
    }

    /// Drops 100% of cached thumbnails and releases backing buffer capacity.
    /// Invoked on `DeepDormant` / `TrimEphemeralCaches`.
    pub fn clear(&mut self) -> usize {
        let count = self.entries.len();
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.total_bytes = 0;
        count
    }
}

/// Pure, event-driven File Shelf state machine embedded in [`crate::machine::NotchMachine`].
///
/// Tracks staged [`ShelfItem`]s, drop-hover highlight state, paging across the 4-slot tray,
/// and the strict 16-item LRU [`ThumbnailCache`] with monotonic epoch fencing so async
/// QuickLook completions arriving after a `DeepDormant` flush can never repopulate memory.
#[derive(Clone, Debug, Default)]
pub struct ShelfState {
    items: Vec<ShelfItem>,
    thumbnails: ThumbnailCache,
    requested_thumbnails: HashSet<String>,
    thumbnail_epoch: u64,
    drop_hovered: bool,
    notch_dragging: bool,
    page: usize,
    revision: u64,
}

impl ShelfState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&ShelfItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Returns the slice of staged items visible on the active tray page (up to `4`).
    pub fn visible_items(&self) -> &[ShelfItem] {
        if self.items.is_empty() {
            return &[];
        }
        let start = (self.page * SHELF_PAGE_SIZE).min(self.items.len());
        let end = (start + SHELF_PAGE_SIZE).min(self.items.len());
        &self.items[start..end]
    }

    pub const fn page(&self) -> usize {
        self.page
    }

    pub fn page_count(&self) -> usize {
        self.items.len().div_ceil(SHELF_PAGE_SIZE).max(1)
    }

    pub const fn can_prev_page(&self) -> bool {
        self.page > 0
    }

    pub fn can_next_page(&self) -> bool {
        self.page + 1 < self.page_count()
    }

    /// `true` strictly when a file drag is hovering directly over the File Shelf drop tray.
    pub const fn is_drop_hovered(&self) -> bool {
        self.drop_hovered
    }

    /// `true` whenever the File Shelf drop target should visually highlight (either direct
    /// tray drop-hover or top-edge file drag wake onto the Shelf tab).
    pub const fn is_drop_highlighted(&self) -> bool {
        self.drop_hovered || self.notch_dragging
    }

    pub fn thumbnail(&self, id: &str) -> Option<&ThumbnailImage> {
        self.thumbnails.peek(id)
    }

    pub fn thumbnail_cache_len(&self) -> usize {
        self.thumbnails.len()
    }

    pub const fn thumbnail_cache_bytes(&self) -> usize {
        self.thumbnails.total_bytes()
    }

    pub const fn thumbnail_epoch(&self) -> u64 {
        self.thumbnail_epoch
    }

    /// Monotonic revision counter bumped on every visible shelf change for `rune::memo`.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Directly populates shelf items, drop-hover flag, and optional thumbnails for deterministic
    /// headless `--scene` snapshots and UI tests.
    pub fn set_for_scene(
        &mut self,
        items: Vec<ShelfItem>,
        drop_hovered: bool,
        thumbnails: Vec<(String, ThumbnailImage)>,
    ) {
        self.items = items;
        self.thumbnails.clear();
        self.requested_thumbnails.clear();
        for (id, img) in thumbnails {
            let _ = self.thumbnails.insert(id, img);
        }
        self.drop_hovered = drop_hovered;
        self.notch_dragging = false;
        self.page = 0;
        self.bump_revision();
    }

    pub(crate) fn on_items_loaded(&mut self, incoming: Vec<ShelfItem>) -> Effects<PlatformCommand> {
        let had_existing = !self.items.is_empty();
        let mut seen: HashSet<String> = self.items.iter().map(ShelfItem::identity_key).collect();
        let mut appended = false;

        for item in incoming {
            if seen.insert(item.identity_key()) {
                self.items.push(item);
                appended = true;
            }
        }

        if appended || !had_existing {
            self.clamp_page();
            self.bump_revision();
        }

        if had_existing && appended {
            Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
        } else {
            Effects::none()
        }
    }

    pub(crate) fn on_drop_hover_changed(&mut self, hovering: bool) {
        if self.drop_hovered != hovering {
            self.drop_hovered = hovering;
            self.bump_revision();
        }
    }

    pub(crate) fn set_notch_dragging(&mut self, dragging: bool) {
        let changed = self.notch_dragging != dragging || (!dragging && self.drop_hovered);
        self.notch_dragging = dragging;
        if !dragging {
            self.drop_hovered = false;
        }
        if changed {
            self.bump_revision();
        }
    }

    pub(crate) fn on_files_dropped(&mut self, paths: Vec<PathBuf>) -> Effects<PlatformCommand> {
        let prev_highlight = self.is_drop_highlighted();
        self.drop_hovered = false;
        self.notch_dragging = false;

        let mut existing_keys: HashSet<String> =
            self.items.iter().map(ShelfItem::identity_key).collect();
        let mut added: Vec<ShelfItem> = Vec::new();

        for raw_path in paths {
            if raw_path.as_os_str().is_empty() {
                continue;
            }
            let item = ShelfItem::from_path(&raw_path);
            let key = item.identity_key();
            if existing_keys.insert(key) {
                added.push(item);
            }
        }

        if added.is_empty() {
            if prev_highlight {
                self.bump_revision();
            }
            return Effects::none();
        }

        let mut effects = Effects::none();
        let epoch = self.thumbnail_epoch;
        for item in &added {
            self.requested_thumbnails.insert(item.id.clone());
            effects.push(PlatformCommand::PrepareShelfItem {
                id: item.id.clone(),
                path: item.path.clone(),
                epoch,
            });
        }

        // Prepend newly staged items in drop order so they are immediately visible on page 0.
        added.append(&mut self.items);
        self.items = added;
        self.page = 0;
        self.bump_revision();

        effects.push(PlatformCommand::SaveShelf(self.items.clone()));
        effects
    }

    pub(crate) fn on_item_prepared(
        &mut self,
        id: String,
        canonical_path: PathBuf,
        bookmark_b64: Option<String>,
        file_size: u64,
        is_dir: bool,
    ) -> Effects<PlatformCommand> {
        let Some(idx) = self.items.iter().position(|item| item.id == id) else {
            return Effects::none();
        };

        let normalized = normalize_path(&canonical_path);
        let target_key = normalized.to_string_lossy().into_owned();
        let decoded_bm = bookmark_b64.as_deref().and_then(decode_base64);

        // If canonicalization reveals this file duplicates another already-staged entry,
        // merge the fresh bookmark into the surviving entry and drop the duplicate.
        if let Some(dup_idx) = self
            .items
            .iter()
            .enumerate()
            .find(|(i, item)| *i != idx && item.identity_key() == target_key)
            .map(|(i, _)| i)
        {
            if let Some(bm) = decoded_bm {
                self.items[dup_idx].set_bookmark_bytes(Some(&bm));
            }
            self.items.remove(idx);
            self.thumbnails.remove(&id);
            self.requested_thumbnails.remove(&id);
            self.clamp_page();
            self.bump_revision();
            return Effects::one(PlatformCommand::SaveShelf(self.items.clone()));
        }

        self.items[idx].apply_resolved_metadata(normalized, decoded_bm, file_size, is_dir);
        self.bump_revision();
        Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
    }

    pub(crate) fn on_item_invalidated(&mut self, id: &str) -> Effects<PlatformCommand> {
        let Some(idx) = self.items.iter().position(|item| item.id == id) else {
            return Effects::none();
        };
        self.items.remove(idx);
        self.thumbnails.remove(id);
        self.requested_thumbnails.remove(id);
        self.clamp_page();
        self.bump_revision();
        Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
    }

    pub(crate) fn on_thumbnail_ready(
        &mut self,
        id: String,
        epoch: u64,
        thumbnail: ThumbnailImage,
    ) -> bool {
        if epoch != self.thumbnail_epoch {
            return false;
        }
        self.requested_thumbnails.remove(&id);
        if !self.items.iter().any(|item| item.id == id) {
            return false;
        }
        let _ = self.thumbnails.insert(id, thumbnail);
        self.bump_revision();
        true
    }

    pub(crate) fn on_reveal_item(&self, id: &str) -> Effects<PlatformCommand> {
        let Some(item) = self.get(id) else {
            return Effects::none();
        };
        Effects::one(PlatformCommand::RevealShelfItem {
            path: item.path.clone(),
            bookmark_b64: item.bookmark_b64.clone(),
        })
    }

    pub(crate) fn on_remove_item(&mut self, id: &str) -> Effects<PlatformCommand> {
        let Some(idx) = self.items.iter().position(|item| item.id == id) else {
            return Effects::none();
        };
        self.items.remove(idx);
        self.thumbnails.remove(id);
        self.requested_thumbnails.remove(id);
        self.clamp_page();
        self.bump_revision();
        Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
    }

    pub(crate) fn on_set_page(
        &mut self,
        page: usize,
        shelf_visible: bool,
    ) -> Effects<PlatformCommand> {
        let clamped = page.min(self.page_count().saturating_sub(1));
        if clamped == self.page {
            return Effects::none();
        }
        self.page = clamped;
        self.bump_revision();
        if shelf_visible {
            self.request_visible_thumbnails()
        } else {
            Effects::none()
        }
    }

    /// Lazily requests QuickLook thumbnails for visible items not currently cached or in-flight.
    pub(crate) fn request_visible_thumbnails(&mut self) -> Effects<PlatformCommand> {
        let epoch = self.thumbnail_epoch;
        let start = (self.page * SHELF_PAGE_SIZE).min(self.items.len());
        let end = (start + SHELF_PAGE_SIZE).min(self.items.len());

        let mut effects = Effects::none();
        for item in &self.items[start..end] {
            if !self.thumbnails.contains(&item.id)
                && self.requested_thumbnails.insert(item.id.clone())
            {
                effects.push(PlatformCommand::RequestShelfThumbnail {
                    id: item.id.clone(),
                    path: item.path.clone(),
                    bookmark_b64: item.bookmark_b64.clone(),
                    epoch,
                });
            }
        }
        effects
    }

    /// Flushes 100% of cached thumbnails and advances `thumbnail_epoch` to fence stale async
    /// completions. Called on `DeepDormant` and `ForceDeepDormant`.
    pub(crate) fn clear_thumbnails(&mut self) -> usize {
        let cleared = self.thumbnails.clear();
        self.requested_thumbnails.clear();
        self.requested_thumbnails.shrink_to_fit();
        self.thumbnail_epoch = self.thumbnail_epoch.wrapping_add(1);
        if cleared > 0 {
            self.bump_revision();
        }
        cleared
    }

    fn clamp_page(&mut self) {
        let max_page = self.page_count().saturating_sub(1);
        if self.page > max_page {
            self.page = max_page;
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Zero-dependency RFC 4648 standard Base64 encoder (used for `NSURL` security-scoped bookmarks).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Zero-dependency RFC 4648 standard Base64 decoder. Returns `None` on malformed input.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    if bytes.is_empty() {
        return Some(Vec::new());
    }

    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };

    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let last_chunk_idx = bytes.len() / 4 - 1;
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let c0 = val(chunk[0])?;
        let c1 = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 || pad3) && idx != last_chunk_idx {
            return None;
        }
        if pad2 && !pad3 {
            return None;
        }

        let c2 = if pad2 { 0 } else { val(chunk[2])? };
        let c3 = if pad3 { 0 } else { val(chunk[3])? };
        let triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}
