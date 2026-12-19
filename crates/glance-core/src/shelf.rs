//! Pure Shelf domain model (staged files and text snippets), atomic bookmark persistence
//! (`shelf.json`), and strict 16-item LRU thumbnail cache (`<= 96×96×4` per entry, `<= 576 KiB` cap).
//!
//! Zero OS or AppKit dependencies; macOS bookmark creation/resolution and QuickLook
//! thumbnail generation plug cleanly across the `PlatformBridge` seam.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::data_root::{DataRoot, DataRootError};
use crate::diag::{self, Level};
use crate::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, PayloadTrash,
    drop_cache_payload_files_in, sanitize_file_name,
};
use crate::effect::Effects;
use crate::platform::PlatformCommand;

static SHELF_ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Number of shelf cards displayed per horizontal tray page inside the expanded notch.
pub const SHELF_PAGE_SIZE: usize = 4;

/// Strict maximum number of staged Shelf entries (files + text) retained at once.
pub const SHELF_MAX_ITEMS: usize = 16;

/// Maximum UTF-8 byte length of one staged text snippet (`64 KiB`).
///
/// Text over this cap is rejected whole; it is never silently truncated.
pub const SHELF_TEXT_MAX_BYTES: usize = 64 * 1024;

/// Hard total UTF-8 byte budget for all staged text snippets (`256 KiB`).
///
/// Older text entries are evicted from the tail once the budget is exceeded, so the
/// Shelf can never accumulate more than four maximum-size snippets.
pub const SHELF_TEXT_TOTAL_MAX_BYTES: usize = 256 * 1024;

/// Maximum characters retained in a text entry's derived first-line display name.
pub const SHELF_TEXT_DISPLAY_NAME_MAX_CHARS: usize = 48;

/// Decodes plain UTF-8 bytes (such as the general pasteboard's text flavor) into an exact
/// Shelf text payload.
///
/// Empty, over-cap, and invalid UTF-8 input is rejected whole; it is never truncated. Keeping
/// this rule here lets the macOS pasteboard adapter stay a thin `NSPasteboard` wrapper.
pub fn decode_shelf_text_utf8(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > SHELF_TEXT_MAX_BYTES {
        return None;
    }
    String::from_utf8(bytes.to_vec()).ok()
}

/// Whether `text` may be written as a Shelf text payload (non-empty and within the 64 KiB cap).
pub fn shelf_text_fits(text: &str) -> bool {
    !text.is_empty() && text.len() <= SHELF_TEXT_MAX_BYTES
}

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

/// Broad shelf category derived from directory status and extension, used for crisp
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
    /// Staged text snippet (never a file on disk).
    Text,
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

/// Persisted metadata for a single staged file on Glance's Shelf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfFile {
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
    /// Optional human title shown in the Shelf instead of the real file name.
    ///
    /// Only pasted clipboard images set it: their cache file is content-addressed, so the
    /// real name carries a hash that means nothing to the user. Regular files display their
    /// real name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name_override: Option<String>,
    /// Optional app-owned hard-link path with a human file name for drag-out and copy.
    ///
    /// Pasted images keep their content-addressed cache path as the dedupe identity and get
    /// a stable, symlink-free hard link ("Screenshot.png" / "Pasted Image.png") so an
    /// outbound drag or `Cmd+C` writes a sensible name. Regular files leave this `None` and
    /// use `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_path: Option<PathBuf>,
    /// Unix epoch timestamp (seconds) when the item was staged.
    #[serde(default)]
    pub added_epoch_secs: u64,
    /// Whether the last validation could not reach this file (for example an unmounted volume).
    ///
    /// Runtime-only: the badge and outbound refusal derive from it, but it is never persisted,
    /// so an absent volume can neither rewrite `shelf.json` nor leave a stale badge behind.
    #[serde(skip)]
    pub offline: bool,
}

impl ShelfFile {
    /// Constructs a [`ShelfFile`] purely from a filesystem path without blocking I/O.
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::from_path_with_meta(path, 0, false, None)
    }

    /// Constructs a [`ShelfFile`] from a path along with resolved metadata and optional bookmark.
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
            display_name_override: None,
            export_path: None,
            added_epoch_secs: 0,
            offline: false,
        }
    }

    /// `true` when the file is retained but currently unreachable (the "offline" badge).
    pub const fn is_offline(&self) -> bool {
        self.offline
    }

    /// Marks the staged file as offline after validation could not reach it.
    pub fn mark_offline(&mut self) {
        self.offline = true;
    }

    /// The title the Shelf shows for this file: the friendly override when present, otherwise
    /// the real file name.
    pub fn visible_name(&self) -> &str {
        self.display_name_override
            .as_deref()
            .unwrap_or(&self.display_name)
    }

    /// The path an outbound drag or copy should expose: the friendly hard link when it still
    /// exists, otherwise the real (content-addressed) cache path.
    pub fn outgoing_path(&self) -> &Path {
        self.export_path
            .as_deref()
            .filter(|path| path.exists())
            .unwrap_or(&self.path)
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
    /// while preserving `self.id`.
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
        self.offline = false;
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

/// Persisted payload for a single text snippet staged on Glance's Shelf.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfText {
    /// Stable deterministic identifier derived from the exact text contents.
    pub id: String,
    /// Derived first-line preview shown as the row title.
    pub display_name: String,
    /// Exact staged text (never truncated).
    pub text: String,
    /// Unicode scalar count of [`Self::text`], persisted for cheap detail labels.
    #[serde(default)]
    pub char_count: usize,
    /// Unix epoch timestamp (seconds) when the item was staged.
    #[serde(default)]
    pub added_epoch_secs: u64,
}

impl ShelfText {
    /// Constructs a [`ShelfText`] when `text` is non-empty and within [`SHELF_TEXT_MAX_BYTES`].
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        if !shelf_text_fits(&text) {
            return None;
        }
        Some(Self {
            id: stable_text_id(&text),
            display_name: text_display_name(&text),
            char_count: text.chars().count(),
            text,
            added_epoch_secs: 0,
        })
    }

    /// Returns `true` when this text can legally live on the Shelf.
    pub fn is_valid(&self) -> bool {
        shelf_text_fits(&self.text)
    }

    /// Recomputes the deterministic id, first-line display name, and character count.
    /// Returns `true` when any persisted field was stale.
    pub fn normalize(&mut self) -> bool {
        let id = stable_text_id(&self.text);
        let display_name = text_display_name(&self.text);
        let char_count = self.text.chars().count();
        let changed =
            self.id != id || self.display_name != display_name || self.char_count != char_count;
        self.id = id;
        self.display_name = display_name;
        self.char_count = char_count;
        changed
    }

    /// Formats the character-count detail label for the text row.
    pub fn subtitle_label(&self) -> String {
        if self.char_count == 1 {
            String::from("1 character")
        } else {
            format!("{} characters", self.char_count)
        }
    }
}

/// Staged Shelf payload: either a file reference or an exact text snippet.
///
/// Serialized untagged so existing file-only `shelf.json` documents continue to load as
/// [`ShelfEntry::File`]; a `path` marks a file and a `text` field marks a text snippet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfEntry {
    File(ShelfFile),
    Text(ShelfText),
}

impl ShelfEntry {
    /// Constructs a file entry purely from a filesystem path.
    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self::File(ShelfFile::from_path(path))
    }

    /// Constructs a file entry from a path with resolved metadata and optional bookmark.
    pub fn from_path_with_meta(
        path: impl AsRef<Path>,
        file_size: u64,
        is_dir: bool,
        bookmark_bytes: Option<&[u8]>,
    ) -> Self {
        Self::File(ShelfFile::from_path_with_meta(
            path,
            file_size,
            is_dir,
            bookmark_bytes,
        ))
    }

    /// Constructs a text entry when `text` is non-empty and within the 64 KiB cap.
    pub fn text(text: impl Into<String>) -> Option<Self> {
        ShelfText::new(text).map(Self::Text)
    }

    pub fn id(&self) -> &str {
        match self {
            Self::File(file) => &file.id,
            Self::Text(text) => &text.id,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::File(file) => file.visible_name(),
            Self::Text(text) => &text.display_name,
        }
    }

    pub const fn category(&self) -> ShelfFileCategory {
        match self {
            Self::File(file) => file.category,
            Self::Text(_) => ShelfFileCategory::Text,
        }
    }

    pub const fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }

    pub const fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    /// `true` when this is a file entry that is retained but currently unreachable.
    pub fn is_offline(&self) -> bool {
        self.as_file().is_some_and(ShelfFile::is_offline)
    }

    pub fn as_file(&self) -> Option<&ShelfFile> {
        match self {
            Self::File(file) => Some(file),
            Self::Text(_) => None,
        }
    }

    pub fn as_file_mut(&mut self) -> Option<&mut ShelfFile> {
        match self {
            Self::File(file) => Some(file),
            Self::Text(_) => None,
        }
    }

    pub fn as_text(&self) -> Option<&ShelfText> {
        match self {
            Self::File(_) => None,
            Self::Text(text) => Some(text),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.as_file().map(|file| file.path.as_path())
    }

    /// The path an outbound drag/copy should expose (friendly hard link when present).
    pub fn outgoing_path(&self) -> Option<&Path> {
        self.as_file().map(ShelfFile::outgoing_path)
    }

    /// Optional friendly hard-link path for outbound drag/copy.
    pub fn export_path(&self) -> Option<&Path> {
        self.as_file().and_then(|file| file.export_path.as_deref())
    }

    pub fn bookmark_b64(&self) -> Option<&str> {
        self.as_file().and_then(|file| file.bookmark_b64.as_deref())
    }

    pub fn bookmark_bytes(&self) -> Option<Vec<u8>> {
        self.as_file().and_then(ShelfFile::bookmark_bytes)
    }

    /// Encodes and stores optional raw security-scoped bookmark bytes (file entries only).
    pub fn set_bookmark_bytes(&mut self, bytes: Option<&[u8]>) {
        if let Some(file) = self.as_file_mut() {
            file.set_bookmark_bytes(bytes);
        }
    }

    pub fn text_contents(&self) -> Option<&str> {
        self.as_text().map(|text| text.text.as_str())
    }

    pub fn text_bytes(&self) -> usize {
        self.as_text().map_or(0, |text| text.text.len())
    }

    pub fn added_epoch_secs(&self) -> u64 {
        match self {
            Self::File(file) => file.added_epoch_secs,
            Self::Text(text) => text.added_epoch_secs,
        }
    }

    /// Stable identity key used for persistence de-duplication. Text uses the content hash;
    /// callers that must guarantee exactness compare [`Self::same_content`].
    pub fn identity_key(&self) -> String {
        match self {
            Self::File(file) => file.identity_key(),
            Self::Text(text) => format!("text:{}", text.id),
        }
    }

    /// Exact-content equality: normalized path for files, exact text for snippets.
    pub fn same_content(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) => a.identity_key() == b.identity_key(),
            (Self::Text(a), Self::Text(b)) => a.text == b.text,
            _ => false,
        }
    }

    /// Formats a compact human-readable type/size/count subtitle for shelf cards.
    pub fn subtitle_label(&self) -> String {
        match self {
            Self::File(file) => file.subtitle_label(),
            Self::Text(text) => text.subtitle_label(),
        }
    }
}

impl Serialize for ShelfEntry {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::File(file) => file.serialize(serializer),
            Self::Text(text) => text.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ShelfEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            File(ShelfFile),
            Text(ShelfText),
        }

        Ok(match Repr::deserialize(deserializer)? {
            Repr::File(file) => Self::File(file),
            Repr::Text(mut text) => {
                text.normalize();
                Self::Text(text)
            }
        })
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

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

fn fnv1a(prefix: &[u8], bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in prefix.iter().chain(bytes) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Deterministic 64-bit FNV-1a lowercase hex identifier for a normalized path.
pub fn stable_path_id(path: &Path) -> String {
    let normalized = normalize_path(path);
    format!(
        "{:016x}",
        fnv1a(b"", normalized.as_os_str().as_encoded_bytes())
    )
}

/// Deterministic 64-bit FNV-1a lowercase hex identifier for exact text content.
pub fn stable_text_id(text: &str) -> String {
    format!("{:016x}", fnv1a(b"glance:text\0", text.as_bytes()))
}

/// Derives the bounded first-line display name for a text snippet.
fn text_display_name(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or_default().trim();
    let first_line = if first_line.is_empty() {
        "Text"
    } else {
        first_line
    };
    if first_line.chars().count() <= SHELF_TEXT_DISPLAY_NAME_MAX_CHARS {
        return first_line.to_owned();
    }
    let mut truncated: String = first_line
        .chars()
        .take(SHELF_TEXT_DISPLAY_NAME_MAX_CHARS.saturating_sub(1))
        .collect();
    truncated.push('…');
    truncated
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
    DataRoot(DataRootError),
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
            Self::DataRoot(err) => write!(f, "cannot locate Glance shelf: {err}"),
            Self::Io { path, source } => {
                write!(f, "shelf I/O error at {}: {source}", path.display())
            }
            Self::Json(err) => write!(f, "shelf JSON error: {err}"),
        }
    }
}

impl crate::diag::ErrorSummary for ShelfError {
    fn kind(&self) -> &'static str {
        match self {
            Self::MissingHomeDir => "missing_home",
            Self::DataRoot(_) => "data_root",
            Self::Io { .. } => "io",
            Self::Json(_) => "json",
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

impl std::error::Error for ShelfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MissingHomeDir => None,
            Self::DataRoot(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::Json(err) => Some(err),
        }
    }
}

/// One outbound user action that needs a concrete readable file path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutboundPurpose {
    DragOut,
    Copy,
    Share,
    Reveal,
    Preview,
}

impl OutboundPurpose {
    pub const fn label(self) -> &'static str {
        match self {
            Self::DragOut => "drag_out",
            Self::Copy => "copy",
            Self::Share => "share",
            Self::Reveal => "reveal",
            Self::Preview => "preview",
        }
    }
}

/// Why one outbound action could not resolve a staged entry to a file path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboundError {
    /// Text entries have no file path; callers handle text through their text channel.
    NotAFile,
    /// An ejected/unreadable volume entry stays on the Shelf but cannot be sent out.
    Offline,
    /// Neither the stored path nor its bookmark resolved to a live file.
    MissingTarget { path: PathBuf },
    /// A persisted bookmark existed but the platform resolver refused or failed it.
    BookmarkResolutionFailed(String),
}

impl OutboundError {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::NotAFile => "not_a_file",
            Self::Offline => "offline",
            Self::MissingTarget { .. } => "missing_target",
            Self::BookmarkResolutionFailed(_) => "bookmark_failed",
        }
    }
}

impl fmt::Display for OutboundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile => f.write_str("entry is not a file"),
            Self::Offline => f.write_str("entry is offline"),
            Self::MissingTarget { path } => {
                write!(f, "staged file is missing: {}", path.display())
            }
            Self::BookmarkResolutionFailed(reason) => {
                write!(f, "staged file bookmark failed: {reason}")
            }
        }
    }
}

impl std::error::Error for OutboundError {}

/// The single resolved representation of one staged file for one outbound action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOutbound {
    pub purpose: OutboundPurpose,
    pub path: PathBuf,
    pub display_name: String,
    /// `true` when the stored path was gone and a persisted bookmark supplied the live path.
    pub used_bookmark: bool,
    /// `true` when a Glance-owned copy resolved through a friendly-name export link.
    pub used_friendly_export: bool,
}

/// One outbound path policy for drag-out, copy, share, reveal and preview (05-F4, #136).
///
/// - Moved originals resolve through their persisted bookmark when the stored path is gone.
/// - Glance-owned copies (pasted images and promised files with a friendly title) expose a
///   friendly-name export link for drag-out, copy and share (AirDrop/Share), never the raw
///   content-addressed cache file name.
/// - Reveal and preview keep the stored/bookmark-resolved file path.
/// - Every failure is logged with a stable `shelf.outbound_failed` event; the path, file name
///   and resolver detail are personal content and are logged hashed.
#[derive(Clone, Debug, Default)]
pub struct ShelfOutboundResolver {
    exports_root: Option<PathBuf>,
}

impl ShelfOutboundResolver {
    pub const fn new() -> Self {
        Self { exports_root: None }
    }

    /// Builds a resolver that can create/reuse friendly export links under `exports_root`
    /// (normally [`ShelfStorage::exports_root`]) for Glance-owned copies.
    pub fn with_exports_root(exports_root: impl Into<PathBuf>) -> Self {
        Self {
            exports_root: Some(exports_root.into()),
        }
    }

    pub fn resolve(
        &self,
        entry: &ShelfEntry,
        purpose: OutboundPurpose,
        resolve_bookmark: &dyn Fn(&[u8]) -> Result<PathBuf, String>,
    ) -> Result<ResolvedOutbound, OutboundError> {
        let Some(file) = entry.as_file() else {
            let error = OutboundError::NotAFile;
            log_outbound_failure(entry.id(), purpose, None, &error, None);
            return Err(error);
        };
        let result = self.resolve_file(file, purpose, resolve_bookmark);
        if let Err(error) = &result {
            let detail = match error {
                OutboundError::BookmarkResolutionFailed(detail) => Some(detail.as_str()),
                _ => None,
            };
            log_outbound_failure(&file.id, purpose, Some(&file.path), error, detail);
        }
        result
    }

    pub fn resolve_file(
        &self,
        file: &ShelfFile,
        purpose: OutboundPurpose,
        resolve_bookmark: &dyn Fn(&[u8]) -> Result<PathBuf, String>,
    ) -> Result<ResolvedOutbound, OutboundError> {
        if file.is_offline() {
            return Err(OutboundError::Offline);
        }

        if matches!(
            purpose,
            OutboundPurpose::DragOut | OutboundPurpose::Copy | OutboundPurpose::Share
        ) {
            if let Some(export) = file.export_path.as_deref().filter(|path| path.is_file()) {
                return Ok(resolved_outbound(
                    purpose,
                    export.to_path_buf(),
                    false,
                    true,
                ));
            }
            if file.display_name_override.is_some()
                && let Some(exports_root) = &self.exports_root
                && let Some(export) = ensure_friendly_export(file, exports_root)
            {
                return Ok(resolved_outbound(purpose, export, false, true));
            }
        }

        if file.path.exists() {
            return Ok(resolved_outbound(
                purpose,
                normalize_path(&file.path),
                false,
                false,
            ));
        }

        let Some(bookmark) = file.bookmark_bytes() else {
            return Err(OutboundError::MissingTarget {
                path: file.path.clone(),
            });
        };
        match resolve_bookmark(&bookmark) {
            Ok(resolved) => {
                let normalized = normalize_path(&resolved);
                if normalized.exists() {
                    Ok(resolved_outbound(purpose, normalized, true, false))
                } else {
                    Err(OutboundError::MissingTarget { path: normalized })
                }
            }
            Err(reason) => Err(OutboundError::BookmarkResolutionFailed(reason)),
        }
    }
}

fn resolved_outbound(
    purpose: OutboundPurpose,
    path: PathBuf,
    used_bookmark: bool,
    used_friendly_export: bool,
) -> ResolvedOutbound {
    let display_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    ResolvedOutbound {
        purpose,
        path,
        display_name,
        used_bookmark,
        used_friendly_export,
    }
}

fn ensure_friendly_export(file: &ShelfFile, exports_root: &Path) -> Option<PathBuf> {
    let display_name = file.display_name_override.as_deref()?;
    create_export_link_at(exports_root, &file.id, &file.path, display_name)
}

fn log_outbound_failure(
    id: &str,
    purpose: OutboundPurpose,
    path: Option<&Path>,
    error: &OutboundError,
    detail: Option<&str>,
) {
    let mut event = diag::event(Level::Warn, "shelf.outbound_failed")
        .field("purpose", purpose.label())
        .field("reason", error.kind())
        .field("id", id);
    if let Some(path) = path {
        event = event.private("path", path.display().to_string());
    }
    if let Some(detail) = detail {
        event = event.private("detail", detail);
    }
    event.emit();
}

/// Creates (or reuses) a stable hard link with a human file name under
/// `<cache_root>/Exports/<id>/`.
pub fn create_export_link_in(
    cache_root: &Path,
    id: &str,
    path: &Path,
    display_name: &str,
) -> Option<PathBuf> {
    create_export_link_at(&cache_root.join("Exports"), id, path, display_name)
}

fn create_export_link_at(
    exports_root: &Path,
    id: &str,
    path: &Path,
    display_name: &str,
) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let file_name = sanitize_file_name(display_name, extension);
    let dir = exports_root.join(id);
    fs::create_dir_all(&dir).ok()?;
    let export = dir.join(file_name);
    if export.is_file() {
        return Some(export);
    }
    fs::hard_link(path, &export).ok()?;
    Some(export)
}

/// Removes app-owned export links under `<cache_root>/Exports/` that no longer back a
/// persisted Shelf entry. Returns how many export directories were removed.
pub fn retain_exported_paths_in(cache_root: &Path, paths: &[PathBuf]) -> usize {
    retain_exports_at(&cache_root.join("Exports"), paths)
}

fn retain_exports_at(exports_root: &Path, paths: &[PathBuf]) -> usize {
    let Ok(entries) = fs::read_dir(exports_root) else {
        return 0;
    };
    let keep: HashSet<PathBuf> = paths
        .iter()
        .filter(|path| path.starts_with(exports_root))
        .filter_map(|path| path.parent())
        .map(|parent| fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()))
        .collect();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if keep.contains(&key) {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(err) => {
                diag::event(Level::Warn, "shelf.export_cleanup_failed")
                    .error(&err)
                    .private("path", path.display().to_string())
                    .emit();
            }
        }
    }
    removed
}

/// A payload that was moved aside from the active cache into quarantine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedItem {
    pub original_path: PathBuf,
    pub stored_path: PathBuf,
    pub reason: String,
}

/// Result of checking the retention invariant against the persisted Shelf and quarantine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetentionReport {
    /// Top-level payload files found in the Drop Cache root.
    pub cache_files: usize,
    /// Cache files referenced by an item persisted in `shelf.json`.
    pub referenced_by_persisted: usize,
    /// Retained cache files accounted for as protected/quarantined pre-session payloads.
    pub quarantined: usize,
    /// Files held in `<cache_root>/Quarantine/`.
    pub quarantined_dir_files: usize,
    /// Cache files referenced by neither a persisted nor a quarantined item.
    pub orphans: Vec<PathBuf>,
}

impl RetentionReport {
    /// `true` when every retained cache file is referenced by a persisted or quarantined item.
    pub fn holds(&self) -> bool {
        self.orphans.is_empty()
    }
}

struct ShelfStorageInner {
    cache: DropCache,
    quarantined: Vec<QuarantinedItem>,
    backups: Vec<PathBuf>,
    commits: u64,
}

/// The single writer owning the Shelf save file, the Drop Cache and its export links (#136).
///
/// All mutations serialize through one mutex, so a save, cache collection, export cleanup or
/// quarantine never races another writer. Corrupt save files are quarantined to timestamped
/// backups by [`ShelfStore`]; cache payloads that leave the active set are trash/quarantine
/// managed by [`DropCache`], and [`Self::verify_retention_invariant`] proves every retained
/// cache file is referenced by a persisted or quarantined item.
pub struct ShelfStorage {
    store: ShelfStore,
    cache_root: PathBuf,
    exports_root: PathBuf,
    quarantine_root: PathBuf,
    inner: Mutex<ShelfStorageInner>,
}

impl fmt::Debug for ShelfStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShelfStorage")
            .field("shelf_path", &self.store.path())
            .field("cache_root", &self.cache_root)
            .finish_non_exhaustive()
    }
}

impl ShelfStorage {
    /// Creates one storage owner over `shelf_path` and `cache_root` with default cache bounds.
    pub fn new(shelf_path: impl Into<PathBuf>, cache_root: impl Into<PathBuf>) -> Self {
        Self::with_limits(shelf_path, cache_root, DropCacheLimits::default())
    }

    /// Creates one storage owner with explicit Drop Cache bounds.
    pub fn with_limits(
        shelf_path: impl Into<PathBuf>,
        cache_root: impl Into<PathBuf>,
        limits: DropCacheLimits,
    ) -> Self {
        Self::from_store_with_limits(ShelfStore::new(shelf_path), cache_root, limits)
    }

    /// Creates one storage owner over an existing shared [`ShelfStore`] clone (clones share the
    /// persistence session, startup fence and generation counter) and `cache_root`.
    pub fn from_store_with_limits(
        store: ShelfStore,
        cache_root: impl Into<PathBuf>,
        limits: DropCacheLimits,
    ) -> Self {
        let cache_root = normalize_path(&cache_root.into());
        let exports_root = cache_root.join("Exports");
        let quarantine_root = cache_root.join("Quarantine");
        let quarantined = load_quarantine_records(&quarantine_root);
        let cache = DropCache::new(cache_root.clone(), limits);
        Self {
            store,
            cache_root,
            exports_root,
            quarantine_root,
            inner: Mutex::new(ShelfStorageInner {
                cache,
                quarantined,
                backups: Vec::new(),
                commits: 0,
            }),
        }
    }

    pub fn shelf_path(&self) -> &Path {
        self.store.path()
    }

    pub fn cache_root(&self) -> &Path {
        &self.cache_root
    }

    pub fn exports_root(&self) -> &Path {
        &self.exports_root
    }

    pub fn quarantine_root(&self) -> &Path {
        &self.quarantine_root
    }

    pub fn store(&self) -> &ShelfStore {
        &self.store
    }

    pub fn recovery_held(&self) -> bool {
        self.store.recovery_held()
    }

    pub fn generation(&self) -> u64 {
        self.store.generation()
    }

    /// Durable commits completed through [`Self::commit`].
    pub fn commit_count(&self) -> u64 {
        self.lock_inner().commits
    }

    pub fn record_preexisting_payloads(&self, paths: impl IntoIterator<Item = PathBuf>) {
        self.store.record_preexisting_payloads(paths);
    }

    pub fn mark_startup_applied(&self) {
        self.store.mark_startup_applied();
    }

    pub fn mark_validation_failed(&self) {
        self.store.mark_validation_failed();
    }

    pub fn hold_all_collection(&self) {
        self.store.hold_all_collection();
    }

    /// Loads the save file and records any corrupt-file quarantine backup.
    pub fn load(&self) -> LoadedShelf {
        let loaded = self.store.load_or_empty();
        if let Some(backup) = loaded.quarantined.clone() {
            let mut inner = self.lock_inner();
            if !inner.backups.contains(&backup) {
                inner.backups.push(backup);
            }
        }
        loaded
    }

    pub fn validate_loaded(
        &self,
        loaded: LoadedShelf,
        validator: impl FnMut(&ShelfFile) -> BookmarkValidation,
    ) -> ValidatedShelf {
        self.store.validate_loaded(loaded, validator)
    }

    /// Timestamped backups created when a corrupt save file was quarantined.
    pub fn quarantined_backups(&self) -> Vec<PathBuf> {
        self.lock_inner().backups.clone()
    }

    pub fn quarantined_items(&self) -> Vec<QuarantinedItem> {
        self.lock_inner().quarantined.clone()
    }

    /// Serialized atomic save through the single storage owner.
    pub fn save(&self, items: &[ShelfEntry]) -> Result<(), ShelfError> {
        let _inner = self.lock_inner();
        self.store.save(items)
    }

    /// Persists `items`, collects unreferenced cache/export payloads and counts the commit as
    /// one durable single-writer save.
    pub fn commit(
        &self,
        items: &[ShelfEntry],
        trash: &dyn PayloadTrash,
    ) -> Result<ShelfCommit, ShelfError> {
        let mut inner = self.lock_inner();
        let cache_root = self.cache_root.clone();
        let commit = self.store.save_then_collect(items, |plan| {
            let exported: Vec<PathBuf> = plan
                .items
                .iter()
                .filter_map(|item| item.export_path().map(Path::to_path_buf))
                .collect();
            if plan.collect_exports {
                retain_exported_paths_in(&cache_root, &exported);
            }
            let retained: Vec<PathBuf> = plan
                .items
                .iter()
                .filter_map(|item| item.path().map(Path::to_path_buf))
                .collect();
            inner
                .cache
                .retain_only_except(&retained, plan.protected, trash)
        })?;
        inner.commits = inner.commits.wrapping_add(1);
        Ok(commit)
    }

    pub fn materialize_bytes(
        &self,
        name_hint: &str,
        extension: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        self.lock_inner()
            .cache
            .materialize_bytes(name_hint, extension, data, retention)
    }

    pub fn materialize_image(
        &self,
        name_hint: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        self.lock_inner()
            .cache
            .materialize_image(name_hint, data, retention)
    }

    pub fn materialize_image_content_addressed(
        &self,
        name_hint: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        self.lock_inner()
            .cache
            .materialize_image_content_addressed(name_hint, data, retention)
    }

    pub fn materialize_file(
        &self,
        source: &Path,
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        self.lock_inner().cache.materialize_file(source, retention)
    }

    /// Creates (or reuses) a friendly-name export link owned by this storage.
    pub fn create_export_link(
        &self,
        id: &str,
        source: &Path,
        display_name: &str,
    ) -> Option<PathBuf> {
        create_export_link_at(&self.exports_root, id, source, display_name)
    }

    /// Removes export links no longer referenced by `items`. Returns how many were removed.
    pub fn retain_exports(&self, items: &[ShelfEntry]) -> usize {
        let paths: Vec<PathBuf> = items
            .iter()
            .filter_map(|item| item.export_path().map(Path::to_path_buf))
            .collect();
        retain_exports_at(&self.exports_root, &paths)
    }

    /// Moves one cache payload into `<cache_root>/Quarantine/`, records it in the manifest and
    /// removes it from the active Drop Cache set. The user's bytes are never unlinked.
    pub fn quarantine_cache_file(&self, path: &Path, reason: &str) -> Result<PathBuf, ShelfError> {
        let mut inner = self.lock_inner();
        if !path.exists() {
            return Err(ShelfError::Io {
                path: path.to_path_buf(),
                source: io::Error::new(io::ErrorKind::NotFound, "cache payload is missing"),
            });
        }
        fs::create_dir_all(&self.quarantine_root).map_err(|source| ShelfError::Io {
            path: self.quarantine_root.clone(),
            source,
        })?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("payload");
        let mut target = None;
        for attempt in 0..1000u32 {
            let candidate = if attempt == 0 {
                self.quarantine_root.join(file_name)
            } else {
                self.quarantine_root
                    .join(format!("{attempt:03}-{file_name}"))
            };
            if !candidate.exists() {
                target = Some(candidate);
                break;
            }
        }
        let target = target.ok_or_else(|| ShelfError::Io {
            path: self.quarantine_root.clone(),
            source: io::Error::other("no free quarantine name"),
        })?;
        match fs::rename(path, &target) {
            Ok(()) => {}
            Err(_) => {
                fs::copy(path, &target).map_err(|source| ShelfError::Io {
                    path: target.clone(),
                    source,
                })?;
                fs::remove_file(path).map_err(|source| ShelfError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
            }
        }
        inner.cache.remove(path);
        inner.quarantined.push(QuarantinedItem {
            original_path: normalize_path(path),
            stored_path: normalize_path(&target),
            reason: reason.to_owned(),
        });
        write_quarantine_records(&self.quarantine_root, &inner.quarantined);
        Ok(target)
    }

    /// Proves every retained cache file is referenced by a persisted Shelf item or is
    /// accounted for as a quarantined/protected payload (05-F1/F4, #136).
    pub fn verify_retention_invariant(&self) -> Result<RetentionReport, ShelfError> {
        let inner = self.lock_inner();
        let persisted = match self.store.load() {
            Ok(items) => items,
            Err(ShelfError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Vec::new()
            }
            Err(err) => return Err(err),
        };
        let mut persisted_keys: HashSet<PathBuf> = HashSet::new();
        for item in &persisted {
            if let Some(file) = item.as_file() {
                persisted_keys.insert(shelf_key(&file.path));
                if let Some(export) = &file.export_path {
                    persisted_keys.insert(shelf_key(export));
                }
            }
        }
        let quarantined_keys: HashSet<PathBuf> = inner
            .quarantined
            .iter()
            .flat_map(|record| {
                [
                    shelf_key(&record.original_path),
                    shelf_key(&record.stored_path),
                ]
            })
            .collect();
        let clean = self.store.session.clean_load.load(Ordering::SeqCst);
        let protected_keys: HashSet<PathBuf> = if clean {
            HashSet::new()
        } else {
            self.store
                .session
                .preexisting_payloads
                .lock()
                .map(|paths| paths.iter().map(|path| shelf_key(path)).collect())
                .unwrap_or_default()
        };

        let mut report = RetentionReport::default();
        for file in drop_cache_payload_files_in(&self.cache_root).unwrap_or_default() {
            report.cache_files += 1;
            let key = shelf_key(&file);
            if persisted_keys.contains(&key) {
                report.referenced_by_persisted += 1;
            } else if quarantined_keys.contains(&key) || protected_keys.contains(&key) {
                report.quarantined += 1;
            } else {
                report.orphans.push(file);
            }
        }
        report.quarantined_dir_files =
            count_quarantined_files(&self.quarantine_root).unwrap_or_default();
        Ok(report)
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, ShelfStorageInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn shelf_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

fn count_quarantined_files(root: &Path) -> io::Result<usize> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count += count_quarantined_files(&path)?;
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| name != "records.json")
        {
            count += 1;
        }
    }
    Ok(count)
}

fn load_quarantine_records(root: &Path) -> Vec<QuarantinedItem> {
    let path = root.join("records.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_quarantine_records(root: &Path, records: &[QuarantinedItem]) {
    let Ok(encoded) = serde_json::to_string_pretty(records) else {
        return;
    };
    if fs::create_dir_all(root).is_err() {
        return;
    }
    let path = root.join("records.json");
    let tmp = root.join(format!(".records.json.{}.tmp", std::process::id()));
    if fs::write(&tmp, encoded).is_ok() && fs::rename(&tmp, &path).is_err() {
        drop(fs::remove_file(&tmp));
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

/// Resolves the shelf path for the running identity.
///
/// The production bundle keeps `~/Library/Application Support/Glance/shelf.json`; dev bundles
/// and harnesses resolve through [`DataRoot`].
pub fn default_shelf_path() -> Result<PathBuf, ShelfError> {
    DataRoot::resolve()
        .map(|root| root.shelf_path())
        .map_err(ShelfError::DataRoot)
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
    pub items: Vec<ShelfEntry>,
    pub status: ShelfLoadStatus,
    /// Timestamped backup the unreadable `shelf.json` was moved to, when the load was corrupt.
    pub quarantined: Option<PathBuf>,
}

/// Best-effort reachability of one staged path after a failed filesystem probe.
///
/// The distinction exists so startup never conflates "not mounted / not readable now" with
/// "deleted": only [`Self::Missing`] may prune a persisted entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShelfPathAvailability {
    /// The path exists and metadata was readable.
    Live,
    /// The file is retained but the volume, a parent directory or a permission grant is absent.
    Offline,
    /// The parent directory is reachable and the entry itself is gone.
    Missing,
}

/// Classifies a staged path after a failed metadata probe.
///
/// `NotFound` with a reachable parent directory means the entry was deleted. A missing parent or
/// mount point, a permission denial and every other I/O error mean the file is only temporarily
/// unreachable, so the Shelf keeps it instead of deleting the user's reference.
pub fn classify_shelf_path(path: &Path, error: &io::Error) -> ShelfPathAvailability {
    if path.exists() {
        return ShelfPathAvailability::Live;
    }
    match error.kind() {
        io::ErrorKind::NotFound => {
            let parent_reachable = match path.parent() {
                Some(parent) if parent.as_os_str().is_empty() => true,
                Some(parent) => parent.exists(),
                None => false,
            };
            // `/Volumes/<name>` is a mount point: when it is gone the volume was ejected, not
            // the folder deleted. Keep the reference and show the offline badge.
            let is_volume_mount_point = path
                .parent()
                .is_some_and(|parent| parent == Path::new("/Volumes"));
            if parent_reachable && !is_volume_mount_point {
                ShelfPathAvailability::Missing
            } else {
                ShelfPathAvailability::Offline
            }
        }
        _ => ShelfPathAvailability::Offline,
    }
}

/// Result of validating one persisted [`ShelfFile`] during startup (via macOS security-scoped
/// bookmark resolution or filesystem existence check). Text entries skip this validation.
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
    /// The file is retained but temporarily unreachable (unmounted or unreadable volume).
    /// The entry keeps its persisted reference and is shown with an offline badge.
    Offline,
    /// Target file was deleted or bookmark could not be resolved; prune on startup.
    Invalid,
}

/// Startup validation summary produced by [`ShelfStore::load_and_validate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedShelf {
    pub items: Vec<ShelfEntry>,
    pub status: ShelfLoadStatus,
    pub pruned_count: usize,
    pub refreshed_count: usize,
    /// Retained file entries the validator could not reach (unmounted or unreadable volume).
    pub offline_count: usize,
    /// `true` when items were pruned, deduplicated, or refreshed. The startup path never writes;
    /// the single Shelf writer persists this state after the next mutation.
    pub dirty: bool,
    /// Timestamped backup of the unreadable `shelf.json`, when the load was corrupt.
    pub quarantined: Option<PathBuf>,
}

/// Verdict of a durable Shelf save: its in-process generation and whether cache collection ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShelfCommit {
    pub generation: u64,
    pub collected: ShelfCollection,
    /// Pre-session cache payloads the collector was told to leave alone.
    pub protected: usize,
}

/// What the cache collector may delete after a durable Shelf save.
#[derive(Clone, Copy, Debug)]
pub struct ShelfCollectionPlan<'a> {
    /// The item set that is now durable; the collector keeps payloads referenced by it.
    pub items: &'a [ShelfEntry],
    /// Cache payloads that existed before this session. They are never collected.
    pub protected: &'a [PathBuf],
    /// Export links may be collected only in a session that loaded a valid shelf file.
    pub collect_exports: bool,
}

/// Whether the cache collector ran after a durable Shelf save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShelfCollection {
    /// Collection ran against the just-persisted item set.
    Collected { removed: usize },
    /// The startup snapshot has reached neither the in-memory Shelf nor this save yet, so the
    /// save is a partial view and collection must wait for the merged snapshot.
    HeldForStartup,
    /// The session could not enumerate its pre-session cache payloads, so nothing is collected.
    HeldForUnknownCache,
}

#[derive(Debug, Default)]
struct ShelfSession {
    /// Set once a corrupt/unreadable `shelf.json` was found (diagnostics and `recovery_held`).
    recovery: AtomicBool,
    /// True only when this session loaded a valid `shelf.json`. A session that started
    /// `Missing`, recovered from a corrupt file, or failed validation may collect payloads it
    /// created itself but never the cache files that predate the session.
    clean_load: AtomicBool,
    /// The pre-session cache could not be enumerated; disable collection for this session.
    hold_all_collection: AtomicBool,
    /// Successful durable saves in this process (monotonic).
    generation: AtomicU64,
    /// Cache payload files that existed before this session. They are passed to the collector
    /// as protected when `clean_load` is false.
    preexisting_payloads: Mutex<Vec<PathBuf>>,
    /// Whether the pre-session cache snapshot was recorded (an empty snapshot is still a
    /// recording). A non-clean session without one cannot safely collect anything.
    preexisting_recorded: AtomicBool,
    /// Payload paths of the startup snapshot until a save carries all of them. While armed, a
    /// save that omits any of them is a pre-merge view (a drop before startup items arrived)
    /// and must not collect cache files the startup shelf still references.
    startup_paths: Mutex<Option<HashSet<PathBuf>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ShelfDocument {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default)]
    items: Vec<ShelfEntry>,
}

const fn default_schema_version() -> u32 {
    SHELF_SCHEMA_VERSION
}

/// Enforces the Shelf's item, per-text, and total-text bounds in place.
///
/// Invalid or duplicate entries are dropped first, then the oldest tail entries are evicted
/// until the 16-item cap and 256 KiB text budget hold. Returns `true` when anything changed.
fn sanitize_entries(items: &mut Vec<ShelfEntry>) -> bool {
    let mut changed = false;

    let mut index = 0;
    while index < items.len() {
        let remove = {
            match &mut items[index] {
                ShelfEntry::Text(text) => {
                    if text.normalize() {
                        changed = true;
                    }
                    !text.is_valid()
                }
                ShelfEntry::File(file) => file.path.as_os_str().is_empty(),
            }
        };
        if remove {
            items.remove(index);
            changed = true;
        } else {
            index += 1;
        }
    }

    let mut index = 0;
    while index < items.len() {
        let duplicate = items[..index]
            .iter()
            .any(|previous| previous.same_content(&items[index]));
        if duplicate {
            items.remove(index);
            changed = true;
        } else {
            index += 1;
        }
    }

    if items.len() > SHELF_MAX_ITEMS {
        items.truncate(SHELF_MAX_ITEMS);
        changed = true;
    }

    let mut total_text_bytes: usize = items.iter().map(ShelfEntry::text_bytes).sum();
    while total_text_bytes > SHELF_TEXT_TOTAL_MAX_BYTES {
        let Some(index) = items.iter().rposition(ShelfEntry::is_text) else {
            break;
        };
        if items.len() == 1 {
            break;
        }
        total_text_bytes = total_text_bytes.saturating_sub(items[index].text_bytes());
        items.remove(index);
        changed = true;
    }

    changed
}

/// Atomic JSON persistence store for staged [`ShelfEntry`] payloads (`shelf.json`).
///
/// Writes to a unique sibling temporary file in the same directory, calls `sync_all`,
/// and atomically `rename`s onto the target path so crashes never truncate `shelf.json`.
///
/// The store also carries the process-wide persistence session: the durable-save generation,
/// the pre-session payload protection after a `Missing`, corrupt or validation-failed load, and
/// the startup fence. Clones share it, so the startup reader and the worker agree;
/// [`ShelfStore::save_then_collect`] is the product's one persistence path.
#[derive(Clone, Debug)]
pub struct ShelfStore {
    path: PathBuf,
    /// Shared by every clone, so the startup loader and the worker see the same recovery and
    /// generation state even though they hold the store through separate `Arc`s.
    session: Arc<ShelfSession>,
}

impl ShelfStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            session: Arc::new(ShelfSession::default()),
        }
    }

    /// `true` once this process recovered from a corrupt/unreadable `shelf.json`.
    pub fn recovery_held(&self) -> bool {
        self.session.recovery.load(Ordering::SeqCst)
    }

    /// Durable saves completed by this process so far.
    pub fn generation(&self) -> u64 {
        self.session.generation.load(Ordering::SeqCst)
    }

    /// Marks the startup snapshot as present in the in-memory Shelf. Called on the main thread
    /// immediately after `ShelfItemsLoaded` is dispatched, so a later save is a full view even
    /// when the user's first action was to remove one of the startup items.
    pub fn mark_startup_applied(&self) {
        if let Ok(mut armed) = self.session.startup_paths.lock() {
            *armed = None;
        }
    }

    /// Records the cache payloads that existed before this session. A session that did not load
    /// a valid shelf file never collects them, even after its own saves succeed.
    pub fn record_preexisting_payloads(&self, paths: impl IntoIterator<Item = PathBuf>) {
        if let Ok(mut recorded) = self.session.preexisting_payloads.lock() {
            recorded.clear();
            recorded.extend(paths);
            recorded.sort();
            recorded.dedup();
            self.session
                .preexisting_recorded
                .store(true, Ordering::SeqCst);
        }
    }

    /// Marks startup validation as failed (spawn failure or a contained panic). The session may
    /// still collect the payloads it creates, but not the ones that predate it.
    pub fn mark_validation_failed(&self) {
        self.session.clean_load.store(false, Ordering::SeqCst);
    }

    /// Disables collection for this session because the pre-session cache could not be listed.
    pub fn hold_all_collection(&self) {
        self.session.clean_load.store(false, Ordering::SeqCst);
        self.session
            .hold_all_collection
            .store(true, Ordering::SeqCst);
    }

    /// Opens a store at the running identity's [`DataRoot`] shelf path.
    pub fn default_location() -> Result<Self, ShelfError> {
        default_shelf_path().map(Self::new)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads and parses `shelf.json` strictly without fallback.
    pub fn load(&self) -> Result<Vec<ShelfEntry>, ShelfError> {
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
                Ok(doc) => {
                    self.session.clean_load.store(true, Ordering::SeqCst);
                    self.arm_startup_paths(&doc.items);
                    LoadedShelf {
                        items: doc.items,
                        status: ShelfLoadStatus::Loaded,
                        quarantined: None,
                    }
                }
                Err(err) => self.recover_from_corrupt(err.to_string(), "corrupt_json"),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.session.clean_load.store(false, Ordering::SeqCst);
                self.arm_startup_paths(&[]);
                LoadedShelf {
                    items: Vec::new(),
                    status: ShelfLoadStatus::Missing,
                    quarantined: None,
                }
            }
            Err(err) => self.recover_from_corrupt(err.to_string(), "unreadable"),
        }
    }

    /// Enters the recovery state after an unreadable `shelf.json`, keeping the file as a
    /// timestamped backup. Payloads that predate this session stay protected; collection may
    /// still remove payloads the session creates itself.
    fn recover_from_corrupt(&self, reason: String, cause: &'static str) -> LoadedShelf {
        self.session.recovery.store(true, Ordering::SeqCst);
        self.session.clean_load.store(false, Ordering::SeqCst);
        self.arm_startup_paths(&[]);
        diag::event(Level::Warn, "shelf.recovery_entered")
            .field("cause", cause)
            .field("items", 0)
            .private("path", self.path.display().to_string())
            .emit();

        let quarantined = match self.quarantine_corrupt_file() {
            Ok(path) => {
                diag::event(Level::Info, "shelf.recovery_backup")
                    .private("path", path.display().to_string())
                    .emit();
                Some(path)
            }
            Err(err) => {
                // The original is left untouched when it cannot be moved or copied, so a later
                // save can still be avoided by the operator; the cache stays protected either way.
                diag::event(Level::Error, "shelf.recovery_backup_failed")
                    .error(&err)
                    .emit();
                None
            }
        };

        LoadedShelf {
            items: Vec::new(),
            status: ShelfLoadStatus::RecoveredFromCorrupt { reason },
            quarantined,
        }
    }

    /// Moves the unreadable `shelf.json` to `shelf.json.corrupt-<unix-secs>[-n]`.
    ///
    /// A rename is preferred. If the file cannot be renamed (for example a read-only directory),
    /// a byte-for-byte copy is written to the same timestamped name so the backup still exists
    /// before any later save may replace the original.
    fn quarantine_corrupt_file(&self) -> Result<PathBuf, ShelfError> {
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("shelf.json");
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
            let candidate = self
                .path
                .with_file_name(format!("{file_name}.corrupt-{stamp}{suffix}"));
            if candidate.exists() {
                continue;
            }
            match fs::rename(&self.path, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(err) => last_error = Some(err),
            }
            if fs::copy(&self.path, &candidate).is_ok() {
                return Ok(candidate);
            }
        }
        Err(ShelfError::Io {
            path: self.path.clone(),
            source: last_error
                .unwrap_or_else(|| io::Error::other("no free corrupt-backup file name")),
        })
    }

    /// Loads `shelf.json`, validates file entries using `validator` (e.g., macOS security-scoped
    /// bookmark resolution), keeps text entries as-is (they have no bookmark), prunes deleted or
    /// invalid entries, refreshes stale bookmarks, and enforces the item/text caps.
    ///
    /// Read-only: startup validation never writes `shelf.json`. The single writer persists the
    /// validated state after the next mutation.
    pub fn load_and_validate(
        &self,
        validator: impl FnMut(&ShelfFile) -> BookmarkValidation,
    ) -> ValidatedShelf {
        self.validate_loaded(self.load_or_empty(), validator)
    }

    /// Validates an already-loaded snapshot without touching the save file.
    pub fn validate_loaded(
        &self,
        loaded: LoadedShelf,
        mut validator: impl FnMut(&ShelfFile) -> BookmarkValidation,
    ) -> ValidatedShelf {
        let mut items: Vec<ShelfEntry> = Vec::with_capacity(loaded.items.len());
        let mut pruned_count = 0usize;
        let mut refreshed_count = 0usize;
        let mut offline_count = 0usize;
        let mut dirty = false;

        for entry in loaded.items {
            match entry {
                ShelfEntry::Text(mut text) => {
                    if !text.is_valid() {
                        pruned_count += 1;
                        dirty = true;
                        continue;
                    }
                    if text.normalize() {
                        dirty = true;
                    }
                    if items.iter().any(|existing| {
                        existing
                            .as_text()
                            .is_some_and(|previous| previous.text == text.text)
                    }) {
                        pruned_count += 1;
                        dirty = true;
                        continue;
                    }
                    items.push(ShelfEntry::Text(text));
                }
                ShelfEntry::File(mut file) => match validator(&file) {
                    BookmarkValidation::Valid {
                        resolved_path,
                        file_size,
                        is_dir,
                    } => {
                        let prev_path = file.path.clone();
                        let prev_size = file.file_size;
                        let prev_dir = file.is_dir;
                        file.apply_resolved_metadata(resolved_path, None, file_size, is_dir);
                        let key = file.identity_key();
                        if items.iter().any(|existing| {
                            existing
                                .as_file()
                                .is_some_and(|previous| previous.identity_key() == key)
                        }) {
                            pruned_count += 1;
                            dirty = true;
                            continue;
                        }
                        if file.path != prev_path
                            || file.file_size != prev_size
                            || file.is_dir != prev_dir
                        {
                            dirty = true;
                        }
                        items.push(ShelfEntry::File(file));
                    }
                    BookmarkValidation::Refreshed {
                        resolved_path,
                        bookmark_bytes,
                        file_size,
                        is_dir,
                    } => {
                        file.apply_resolved_metadata(
                            resolved_path,
                            Some(bookmark_bytes),
                            file_size,
                            is_dir,
                        );
                        let key = file.identity_key();
                        if items.iter().any(|existing| {
                            existing
                                .as_file()
                                .is_some_and(|previous| previous.identity_key() == key)
                        }) {
                            pruned_count += 1;
                            dirty = true;
                            continue;
                        }
                        refreshed_count += 1;
                        dirty = true;
                        items.push(ShelfEntry::File(file));
                    }
                    BookmarkValidation::Offline => {
                        file.mark_offline();
                        offline_count += 1;
                        // Offline is runtime state and is never persisted, so an absent volume
                        // neither dirties the document nor causes a save.
                        items.push(ShelfEntry::File(file));
                    }
                    BookmarkValidation::Invalid => {
                        pruned_count += 1;
                        dirty = true;
                    }
                },
            }
        }

        let before_sanitize = items.len();
        if sanitize_entries(&mut items) {
            dirty = true;
        }
        pruned_count += before_sanitize.saturating_sub(items.len());

        self.arm_startup_paths(&items);
        diag::event(Level::Info, "shelf.validation")
            .field("items", items.len())
            .field("pruned", pruned_count)
            .field("refreshed", refreshed_count)
            .field("offline", offline_count)
            .field("dirty", dirty)
            .field("recovery", loaded.quarantined.is_some())
            .emit();
        ValidatedShelf {
            items,
            status: loaded.status,
            pruned_count,
            refreshed_count,
            offline_count,
            dirty,
            quarantined: loaded.quarantined,
        }
    }

    /// Remembers the payload paths still owned by the startup snapshot. A save that omits any of
    /// them is a partial pre-merge view; collection waits until a save carries them all.
    fn arm_startup_paths(&self, items: &[ShelfEntry]) {
        let paths: HashSet<PathBuf> = items
            .iter()
            .filter_map(ShelfEntry::path)
            .map(Path::to_path_buf)
            .collect();
        if let Ok(mut armed) = self.session.startup_paths.lock() {
            *armed = if paths.is_empty() { None } else { Some(paths) };
        }
    }

    /// Persists `items` and then collects cache payloads no longer referenced by them.
    ///
    /// Collection is structurally ordered after a successful durable save: the `collect` closure
    /// never runs when [`ShelfStore::save`] fails. It is also skipped while the startup snapshot
    /// has not reached a save yet.
    ///
    /// Only a session that loaded a valid `shelf.json` may collect payloads that predate it.
    /// `Missing`, recovered and validation-failed sessions pass those cache files to the
    /// collector as protected, while still allowing their own new payloads to be collected.
    pub fn save_then_collect(
        &self,
        items: &[ShelfEntry],
        collect: impl FnOnce(&ShelfCollectionPlan<'_>) -> usize,
    ) -> Result<ShelfCommit, ShelfError> {
        if let Err(err) = self.save(items) {
            diag::event(Level::Error, "shelf.save_failed")
                .error(&err)
                .emit();
            return Err(err);
        }
        let generation = self.session.generation.fetch_add(1, Ordering::SeqCst) + 1;
        diag::event(Level::Info, "shelf.saved")
            .field("generation", generation)
            .field("items", items.len())
            .emit();

        if !self.startup_snapshot_merged(items) {
            diag::event(Level::Warn, "shelf.collection_held")
                .field("generation", generation)
                .field("reason", "startup")
                .emit();
            return Ok(ShelfCommit {
                generation,
                collected: ShelfCollection::HeldForStartup,
                protected: 0,
            });
        }
        if self.session.hold_all_collection.load(Ordering::SeqCst) {
            diag::event(Level::Warn, "shelf.collection_held")
                .field("generation", generation)
                .field("reason", "unknown_cache")
                .emit();
            return Ok(ShelfCommit {
                generation,
                collected: ShelfCollection::HeldForUnknownCache,
                protected: 0,
            });
        }

        let clean = self.session.clean_load.load(Ordering::SeqCst);
        if !clean && !self.session.preexisting_recorded.load(Ordering::SeqCst) {
            // A non-clean session that was never told its pre-session cache cannot know what is
            // safe to delete, so it collects nothing.
            diag::event(Level::Warn, "shelf.collection_held")
                .field("generation", generation)
                .field("reason", "unknown_cache")
                .emit();
            return Ok(ShelfCommit {
                generation,
                collected: ShelfCollection::HeldForUnknownCache,
                protected: 0,
            });
        }
        let protected: Vec<PathBuf> = if clean {
            Vec::new()
        } else {
            self.session
                .preexisting_payloads
                .lock()
                .map(|paths| paths.clone())
                .unwrap_or_default()
        };
        if !clean && !protected.is_empty() {
            diag::event(Level::Warn, "shelf.collection_protected")
                .field("generation", generation)
                .field("protected", protected.len())
                .emit();
        }
        let plan = ShelfCollectionPlan {
            items,
            protected: &protected,
            collect_exports: clean,
        };
        let removed = collect(&plan);
        diag::event(Level::Info, "shelf.collection")
            .field("generation", generation)
            .field("removed", removed)
            .field("protected", plan.protected.len())
            .field("exports", plan.collect_exports)
            .emit();
        Ok(ShelfCommit {
            generation,
            collected: ShelfCollection::Collected { removed },
            protected: plan.protected.len(),
        })
    }

    /// Disarms the startup fence once this save carries every payload path of the startup
    /// snapshot. A save that omits any of them is a pre-merge view and must not collect.
    fn startup_snapshot_merged(&self, items: &[ShelfEntry]) -> bool {
        let Ok(mut armed) = self.session.startup_paths.lock() else {
            return true;
        };
        let Some(paths) = armed.as_ref() else {
            return true;
        };
        let present: HashSet<&Path> = items.iter().filter_map(ShelfEntry::path).collect();
        let merged = paths.iter().all(|path| present.contains(path.as_path()));
        if merged {
            *armed = None;
        }
        merged
    }

    /// Convenience pure-filesystem startup validator that checks `fs::metadata` & canonicalization.
    ///
    /// A path that cannot be reached but whose parent directory still exists is reported as
    /// [`BookmarkValidation::Offline`], so an ejected volume never prunes the staged reference.
    pub fn load_and_prune_existing(&self) -> ValidatedShelf {
        self.load_and_validate(|file| match fs::metadata(&file.path) {
            Ok(meta) => {
                let resolved_path =
                    fs::canonicalize(&file.path).unwrap_or_else(|_| normalize_path(&file.path));
                BookmarkValidation::Valid {
                    resolved_path,
                    file_size: if meta.is_dir() { 0 } else { meta.len() },
                    is_dir: meta.is_dir(),
                }
            }
            Err(err) => match classify_shelf_path(&file.path, &err) {
                ShelfPathAvailability::Missing => BookmarkValidation::Invalid,
                ShelfPathAvailability::Offline => BookmarkValidation::Offline,
                ShelfPathAvailability::Live => BookmarkValidation::Offline,
            },
        })
    }

    /// Atomically persists `items` as pretty JSON via sibling temp file + `sync_all` + `rename`.
    pub fn save(&self, items: &[ShelfEntry]) -> Result<(), ShelfError> {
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

        // The rename is only discovered after a crash once the directory entry itself is
        // durable. Best effort: a filesystem that refuses a directory fsync still has the file.
        #[cfg(unix)]
        if let Ok(dir) = fs::File::open(parent)
            && let Err(source) = dir.sync_all()
        {
            diag::event(Level::Warn, "shelf.dir_sync_failed")
                .error(&ShelfError::Io {
                    path: parent.to_path_buf(),
                    source,
                })
                .emit();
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
    /// Ready for direct reporting into the telemetry gauge (Ticket #11).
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

/// Ephemeral Shelf multi-selection: an ordered set (visual item order) with an anchor that
/// Shift-click extends from and a lead that keyboard actions target.
///
/// The anchor may reference a live entry that is not selected (Cmd-click toggled it off), as
/// AppKit's table selection does. The lead is always a selected entry while the set is non-empty.
/// Selection is never persisted: [`ShelfState`] drops it on restart, and `shelf.json` only carries
/// the staged entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ShelfSelection {
    ids: Vec<String>,
    anchor: Option<String>,
    lead: Option<String>,
}

impl ShelfSelection {
    fn len(&self) -> usize {
        self.ids.len()
    }

    fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|selected| selected == id)
    }

    fn lead(&self) -> Option<&str> {
        self.lead.as_deref()
    }

    fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
        self.lead = None;
    }

    /// A plain click: exactly one entry, which becomes both anchor and lead.
    fn replace(&mut self, id: &str) {
        self.ids.clear();
        self.ids.push(id.to_owned());
        self.anchor = Some(id.to_owned());
        self.lead = Some(id.to_owned());
    }

    /// A Cmd-click: toggles one entry, moves the anchor there, and keeps a live lead.
    fn toggle(&mut self, id: &str) {
        if let Some(idx) = self.ids.iter().position(|selected| selected == id) {
            self.ids.remove(idx);
            if self.lead.as_deref() == Some(id) {
                self.lead = self.ids.last().cloned();
            }
        } else {
            self.ids.push(id.to_owned());
            self.lead = Some(id.to_owned());
        }
        if self.ids.is_empty() {
            self.anchor = None;
            self.lead = None;
        } else {
            self.anchor = Some(id.to_owned());
        }
    }

    /// Drops entries that no longer exist. The anchor survives while its entry does, even when
    /// the anchor itself is not selected. Returns `true` when anything changed.
    ///
    /// The previous state is compared field-by-field; it is never cloned just to detect a
    /// change, because this runs on every staged item, removal and tab activation.
    fn retain_live(&mut self, mut live: impl FnMut(&str) -> bool) -> bool {
        let mut changed = false;
        let ids_before = self.ids.len();
        self.ids.retain(|id| live(id));
        if self.ids.len() != ids_before {
            changed = true;
        }
        if self.ids.is_empty() {
            if self.anchor.is_some() {
                self.anchor = None;
                changed = true;
            }
            if self.lead.is_some() {
                self.lead = None;
                changed = true;
            }
            return changed;
        }
        let lead_is_live = self
            .lead
            .as_deref()
            .is_some_and(|lead| self.ids.iter().any(|id| id == lead));
        if !lead_is_live {
            let next_lead = self.ids.last().cloned();
            if self.lead != next_lead {
                self.lead = next_lead;
                changed = true;
            }
        }
        let anchor_is_live = self.anchor.as_deref().is_some_and(&mut live);
        if !anchor_is_live {
            let next_anchor = self.lead.clone();
            if self.anchor != next_anchor {
                self.anchor = next_anchor;
                changed = true;
            }
        }
        changed
    }
}

/// Which new entries a staging batch selects and highlights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageSelection {
    /// Keep the current selection/highlights (drag/drop behavior).
    Preserve,
    /// Select and optionally highlight the newly staged entries (paste behavior).
    FirstNew,
}

/// Input for [`ShelfCommand::StageBatch`]: every entry of one drop/paste staged in one save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageBatch {
    pub entries: Vec<ShelfEntry>,
    pub selection: StageSelection,
    pub highlight_new: bool,
}

impl StageBatch {
    /// A batch of Finder/pasteboard file paths staged like a paste.
    pub fn files(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Self {
        Self {
            entries: paths
                .into_iter()
                .map(|path| ShelfEntry::from_path(path.as_ref()))
                .collect(),
            selection: StageSelection::FirstNew,
            highlight_new: true,
        }
    }

    /// A batch of already-built entries staged like a paste.
    pub fn entries(entries: Vec<ShelfEntry>) -> Self {
        Self {
            entries,
            selection: StageSelection::FirstNew,
            highlight_new: true,
        }
    }

    /// A batch dropped onto the Shelf: prepend, keep the selection, do not auto-highlight.
    pub fn dropped(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> Self {
        Self {
            entries: paths
                .into_iter()
                .map(|path| ShelfEntry::from_path(path.as_ref()))
                .collect(),
            selection: StageSelection::Preserve,
            highlight_new: false,
        }
    }
}

/// Selection click semantics for [`ShelfCommand::Select`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShelfSelectMode {
    Replace,
    Press,
    Toggle,
    Extend,
}

/// Every Shelf mutation goes through this one command set (#136).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfCommand {
    StageBatch(StageBatch),
    RemoveId(String),
    RemoveSelected,
    Select { id: String, mode: ShelfSelectMode },
    Clear,
    Validate { items: Vec<ShelfEntry>, dirty: bool },
}

/// Immutable snapshot of everything the Shelf UI renders (produced by the reducer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfView {
    pub items: Vec<ShelfEntry>,
    pub page: usize,
    pub page_count: usize,
    pub selected_ids: Vec<String>,
    pub lead_id: Option<String>,
    pub anchor_id: Option<String>,
    pub highlighted_ids: Vec<String>,
    pub revision: u64,
    pub thumbnail_epoch: u64,
    pub thumbnail_cache_len: usize,
    pub thumbnail_cache_bytes: usize,
}

/// Result of one reducer command: the new view and the platform effects it asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct ShelfReduction {
    pub view: ShelfView,
    pub effects: Effects<PlatformCommand>,
}

/// Pure, event-driven Shelf state machine embedded in [`crate::machine::NotchMachine`].
///
/// Tracks staged [`ShelfEntry`] payloads (files and text snippets), ephemeral multi-selection
/// and paste-highlight state, paging across the 4-slot tray, and the strict 16-item LRU
/// [`ThumbnailCache`] with monotonic epoch fencing so async QuickLook completions arriving after
/// a `DeepDormant` flush can never repopulate memory.
#[derive(Clone, Debug, Default)]
pub struct ShelfState {
    items: Vec<ShelfEntry>,
    thumbnails: ThumbnailCache,
    requested_thumbnails: HashSet<String>,
    thumbnail_epoch: u64,
    selection: ShelfSelection,
    highlighted_ids: HashSet<String>,
    page: usize,
    revision: u64,
}

impl ShelfState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of everything the Shelf UI renders.
    pub fn view(&self) -> ShelfView {
        let highlighted_ids = self
            .items
            .iter()
            .filter(|item| self.highlighted_ids.contains(item.id()))
            .map(|item| item.id().to_owned())
            .collect();
        ShelfView {
            items: self.items.clone(),
            page: self.page,
            page_count: self.page_count(),
            selected_ids: self.selection.ids.clone(),
            lead_id: self.selection.lead.clone(),
            anchor_id: self.selection.anchor.clone(),
            highlighted_ids,
            revision: self.revision,
            thumbnail_epoch: self.thumbnail_epoch,
            thumbnail_cache_len: self.thumbnails.len(),
            thumbnail_cache_bytes: self.thumbnails.total_bytes(),
        }
    }

    /// The one Shelf command reducer (#136). Batched staging emits one `SaveShelf` for the
    /// whole batch and returns the resulting [`ShelfView`].
    pub fn apply_command(&mut self, command: ShelfCommand) -> ShelfReduction {
        let effects = match command {
            ShelfCommand::StageBatch(batch) => self.stage_batch(batch),
            ShelfCommand::RemoveId(id) => self.on_remove_item(&id),
            ShelfCommand::RemoveSelected => self.on_remove_selection(),
            ShelfCommand::Select { id, mode } => match mode {
                ShelfSelectMode::Replace => self.on_select_item(&id),
                ShelfSelectMode::Press => self.on_press_item(&id),
                ShelfSelectMode::Toggle => self.on_toggle_selection_item(&id),
                ShelfSelectMode::Extend => self.on_extend_selection(&id),
            },
            ShelfCommand::Clear => self.clear_items(),
            ShelfCommand::Validate { items, dirty } => self.validate_command(items, dirty),
        };
        ShelfReduction {
            view: self.view(),
            effects,
        }
    }

    fn clear_items(&mut self) -> Effects<PlatformCommand> {
        let had_items = !self.items.is_empty();
        let had_state = had_items
            || !self.highlighted_ids.is_empty()
            || !self.selection.is_empty()
            || self.page != 0
            || !self.requested_thumbnails.is_empty();
        if !had_state {
            return Effects::none();
        }
        self.items.clear();
        let _ = self.thumbnails.clear();
        self.requested_thumbnails.clear();
        self.highlighted_ids.clear();
        self.selection.clear();
        self.page = 0;
        self.bump_revision();
        if had_items {
            Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
        } else {
            Effects::none()
        }
    }

    fn validate_command(
        &mut self,
        incoming: Vec<ShelfEntry>,
        dirty: bool,
    ) -> Effects<PlatformCommand> {
        let previous = self.items.clone();
        self.items = incoming;
        let sanitized = sanitize_entries(&mut self.items);
        let items_changed = previous != self.items;
        let old_ids: HashSet<String> = previous.iter().map(|item| item.id().to_owned()).collect();
        let keep: HashSet<String> = self.items.iter().map(|item| item.id().to_owned()).collect();
        for id in old_ids.difference(&keep) {
            self.thumbnails.remove(id);
            self.requested_thumbnails.remove(id);
        }
        self.requested_thumbnails.retain(|id| keep.contains(id));
        self.highlighted_ids.retain(|id| keep.contains(id));
        let selection_changed = self.retain_live_selection();
        let page_before = self.page;
        self.clamp_page();
        let changed =
            dirty || sanitized || items_changed || selection_changed || page_before != self.page;
        if changed {
            self.bump_revision();
        }
        if dirty {
            Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
        } else {
            Effects::none()
        }
    }

    fn stage_batch(&mut self, batch: StageBatch) -> Effects<PlatformCommand> {
        let mut added: Vec<ShelfEntry> = Vec::new();
        for entry in batch.entries {
            if added.len() >= SHELF_MAX_ITEMS {
                break;
            }
            let valid = match &entry {
                ShelfEntry::File(file) => !file.path.as_os_str().is_empty(),
                ShelfEntry::Text(text) => text.is_valid(),
            };
            if !valid
                || self
                    .items
                    .iter()
                    .chain(added.iter())
                    .any(|existing| existing.same_content(&entry))
            {
                continue;
            }
            added.push(entry);
        }
        if added.is_empty() {
            return Effects::none();
        }

        let mut effects = Effects::none();
        let epoch = self.thumbnail_epoch;
        for entry in &added {
            if let Some(file) = entry.as_file() {
                self.requested_thumbnails.insert(file.id.clone());
                effects.push(PlatformCommand::PrepareShelfItem {
                    id: file.id.clone(),
                    path: file.path.clone(),
                    epoch,
                    export_name: file.display_name_override.clone(),
                });
            }
        }

        let new_ids: Vec<String> = added.iter().map(|entry| entry.id().to_owned()).collect();
        added.append(&mut self.items);
        self.items = added;
        let _ = sanitize_entries(&mut self.items);
        self.page = 0;
        match batch.selection {
            StageSelection::Preserve => {
                let _ = self.retain_live_selection();
            }
            StageSelection::FirstNew => {
                self.highlighted_ids = if batch.highlight_new {
                    new_ids
                        .iter()
                        .filter(|id| self.items.iter().any(|item| item.id() == id.as_str()))
                        .cloned()
                        .collect()
                } else {
                    HashSet::new()
                };
                if let Some(first) = new_ids
                    .iter()
                    .find(|id| self.items.iter().any(|item| item.id() == id.as_str()))
                {
                    self.selection.replace(first);
                } else {
                    self.selection.clear();
                }
                let _ = self.retain_live_selection();
            }
        }
        self.bump_revision();
        effects.push(PlatformCommand::SaveShelf(self.items.clone()));
        effects
    }

    pub fn items(&self) -> &[ShelfEntry] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn file_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_file()).count()
    }

    /// Number of file entries an outbound share can actually read right now.
    pub fn online_file_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.as_file().is_some_and(|file| !file.is_offline()))
            .count()
    }

    pub fn text_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_text()).count()
    }

    pub fn get(&self, id: &str) -> Option<&ShelfEntry> {
        self.items.iter().find(|item| item.id() == id)
    }

    /// Returns the slice of staged items visible on the active tray page (up to `4`).
    pub fn visible_items(&self) -> &[ShelfEntry] {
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

    /// Lead selected shelf entry (keyboard mode target), if any.
    pub fn selected_id(&self) -> Option<&str> {
        self.selection.lead()
    }

    /// Every selected entry id, in visual (shelf item) order.
    pub fn selected_ids(&self) -> &[String] {
        &self.selection.ids
    }

    /// Selected entries in visual order, ready for copy, preview, or a multi-item drag payload.
    pub fn selected_entries(&self) -> Vec<&ShelfEntry> {
        self.selection
            .ids
            .iter()
            .filter_map(|id| self.get(id))
            .collect()
    }

    pub fn selection_count(&self) -> usize {
        self.selection.len()
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.contains(id)
    }

    /// Anchor a Shift-click extends from. It may name a live but unselected entry after a
    /// Cmd-click toggled that entry off.
    pub fn selection_anchor(&self) -> Option<&str> {
        self.selection.anchor()
    }

    /// `true` for items staged by the most recent paste that have not been re-selected.
    pub fn is_highlighted(&self, id: &str) -> bool {
        self.highlighted_ids.contains(id)
    }

    pub fn highlighted_count(&self) -> usize {
        self.highlighted_ids.len()
    }

    /// Total resident UTF-8 bytes of all staged text snippets.
    pub fn total_text_bytes(&self) -> usize {
        self.items.iter().map(ShelfEntry::text_bytes).sum()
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

    /// Directly populates shelf items and optional thumbnails for deterministic headless
    /// `--scene` snapshots and UI tests. Drop state lives on the machine.
    pub fn set_for_scene(
        &mut self,
        items: Vec<ShelfEntry>,
        thumbnails: Vec<(String, ThumbnailImage)>,
    ) {
        self.items = items;
        let _ = sanitize_entries(&mut self.items);
        self.thumbnails.clear();
        self.requested_thumbnails.clear();
        for (id, img) in thumbnails {
            if self.items.iter().any(|item| item.id() == id) {
                let _ = self.thumbnails.insert(id, img);
            }
        }
        self.selection.clear();
        self.highlighted_ids.clear();
        self.page = 0;
        self.bump_revision();
    }

    pub(crate) fn on_items_loaded(
        &mut self,
        incoming: Vec<ShelfEntry>,
    ) -> Effects<PlatformCommand> {
        let had_existing = !self.items.is_empty();
        let mut appended = false;

        for item in incoming {
            let valid = match &item {
                ShelfEntry::File(file) => !file.path.as_os_str().is_empty(),
                ShelfEntry::Text(text) => text.is_valid(),
            };
            if !valid
                || self
                    .items
                    .iter()
                    .any(|existing| existing.same_content(&item))
            {
                continue;
            }
            self.items.push(item);
            appended = true;
        }

        let sanitized = sanitize_entries(&mut self.items);
        if appended || sanitized || !had_existing {
            self.clamp_page();
            self.retain_live_selection();
            self.bump_revision();
        }

        if (had_existing && appended) || sanitized {
            Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
        } else {
            Effects::none()
        }
    }

    pub(crate) fn on_files_dropped(&mut self, paths: Vec<PathBuf>) -> Effects<PlatformCommand> {
        self.stage_batch(StageBatch::dropped(paths))
    }

    /// Stages pasted text snippets: prepends, page 0, selects the first, highlights every new
    /// snippet, enforces exact-content dedupe and the item/text budgets, and persists.
    ///
    /// Text never emits `PrepareShelfItem` or `RequestShelfThumbnail`.
    pub(crate) fn on_texts_pasted(&mut self, texts: Vec<String>) -> Effects<PlatformCommand> {
        let entries: Vec<ShelfEntry> = texts.into_iter().filter_map(ShelfEntry::text).collect();
        self.stage_batch(StageBatch {
            entries,
            selection: StageSelection::FirstNew,
            highlight_new: true,
        })
    }

    /// Stages pasted file URLs: prepends, page 0, selects the first new file, highlights every
    /// new file, requests security-scoped bookmark + thumbnail preparation for each, and saves.
    ///
    /// The paths come from the general pasteboard, so this only references the original file:
    /// nothing is copied, moved, or deleted. Empty, duplicate, and already-staged URLs are
    /// ignored; the 16-item cap is enforced like every other staging path.
    pub(crate) fn on_files_pasted(&mut self, paths: Vec<PathBuf>) -> Effects<PlatformCommand> {
        self.stage_pasted_files(paths, None)
    }

    /// Stages one materialized clipboard image with a human title override.
    ///
    /// The cache file stays content-addressed; only the visible title changes.
    pub(crate) fn on_image_pasted(
        &mut self,
        path: PathBuf,
        display_name: String,
    ) -> Effects<PlatformCommand> {
        self.stage_pasted_files(vec![path], Some(display_name))
    }

    /// The id of an existing entry with the same content as `path`, if any.
    ///
    /// Used by the image paste path to present an already-staged content-addressed image
    /// instead of returning early on a duplicate.
    pub(crate) fn same_content_id(&self, path: &Path) -> Option<String> {
        let candidate = ShelfEntry::from_path(path);
        self.items
            .iter()
            .find(|item| item.same_content(&candidate))
            .map(|item| item.id().to_owned())
    }

    /// Reveals an existing entry: pages to it, replaces the selection with it and highlights
    /// it like a fresh paste. Returns `false` when the id is no longer staged.
    pub(crate) fn present_existing_item(&mut self, id: &str) -> bool {
        let Some(index) = self.items.iter().position(|item| item.id() == id) else {
            return false;
        };
        self.page = (index / SHELF_PAGE_SIZE).min(self.page_count().saturating_sub(1));
        self.highlighted_ids.clear();
        self.highlighted_ids.insert(id.to_owned());
        self.selection.replace(id);
        self.bump_revision();
        true
    }

    fn stage_pasted_files(
        &mut self,
        paths: Vec<PathBuf>,
        display_name_override: Option<String>,
    ) -> Effects<PlatformCommand> {
        let entries: Vec<ShelfEntry> = paths
            .into_iter()
            .map(|raw_path| {
                let mut entry = ShelfEntry::from_path(&raw_path);
                if let Some(display_name) = &display_name_override
                    && let Some(file) = entry.as_file_mut()
                {
                    file.display_name_override = Some(display_name.clone());
                }
                entry
            })
            .collect();
        self.stage_batch(StageBatch {
            entries,
            selection: StageSelection::FirstNew,
            highlight_new: true,
        })
    }

    /// Selects a shelf row as the whole selection (a plain click) and clears the transient paste
    /// highlight. Clicking the already lead-selected entry is a no-op.
    pub(crate) fn on_select_item(&mut self, id: &str) -> Effects<PlatformCommand> {
        if !self.items.iter().any(|item| item.id() == id) {
            return Effects::none();
        }
        let highlight_changed = !self.highlighted_ids.is_empty();
        let already_only_selected = self.selection.ids.len() == 1
            && self.selection.ids[0] == id
            && self.selection.anchor.as_deref() == Some(id)
            && self.selection.lead.as_deref() == Some(id);
        if already_only_selected && !highlight_changed {
            return Effects::none();
        }
        self.selection.replace(id);
        self.highlighted_ids.clear();
        self.bump_revision();
        Effects::none()
    }

    /// Mouse-down: selects an unselected tile (replacing the selection) and leaves an existing
    /// multi-selection intact when the tile is already part of it. The subsequent drag payload
    /// is therefore the whole selection for a selected tile and just this tile otherwise.
    pub(crate) fn on_press_item(&mut self, id: &str) -> Effects<PlatformCommand> {
        if !self.items.iter().any(|item| item.id() == id) {
            return Effects::none();
        }
        let highlight_changed = !self.highlighted_ids.is_empty();
        if self.selection.contains(id) {
            if highlight_changed {
                self.highlighted_ids.clear();
                self.bump_revision();
            }
            return Effects::none();
        }
        self.selection.replace(id);
        self.highlighted_ids.clear();
        self.bump_revision();
        Effects::none()
    }

    /// Cmd-click: toggles one entry in the ordered selection and moves the anchor there.
    pub(crate) fn on_toggle_selection_item(&mut self, id: &str) -> Effects<PlatformCommand> {
        if !self.items.iter().any(|item| item.id() == id) {
            return Effects::none();
        }
        self.selection.toggle(id);
        self.sort_selection_by_item_order();
        self.highlighted_ids.clear();
        self.bump_revision();
        Effects::none()
    }

    /// Shift-click: selects the inclusive range between the anchor and the clicked entry,
    /// replacing the previous selection and keeping the anchor where it was.
    pub(crate) fn on_extend_selection(&mut self, id: &str) -> Effects<PlatformCommand> {
        let order: Vec<&str> = self.items.iter().map(ShelfEntry::id).collect();
        let Some(target) = order.iter().position(|candidate| *candidate == id) else {
            return Effects::none();
        };
        let anchor = self
            .selection
            .anchor()
            .and_then(|anchor| order.iter().position(|candidate| *candidate == anchor));
        let Some(anchor) = anchor else {
            self.selection.replace(id);
            self.highlighted_ids.clear();
            self.bump_revision();
            return Effects::none();
        };
        let (start, end) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        self.selection.ids = order[start..=end]
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        self.selection.lead = Some(id.to_owned());
        self.highlighted_ids.clear();
        self.bump_revision();
        Effects::none()
    }

    /// Tab-switch hook: keeps the current selection when it is still live, otherwise selects
    /// the first shelf entry so Shelf keyboard mode always has a target. Offline entries are
    /// re-checked through the adapter, so a volume mounted after launch clears its badge.
    pub(crate) fn on_tab_activated(&mut self) -> Effects<PlatformCommand> {
        let effects = self.revalidate_offline();
        let mut changed = self.retain_live_selection();
        if self.selection.is_empty()
            && let Some(first) = self.items.first()
        {
            self.selection.replace(first.id());
            changed = true;
        }
        if changed {
            self.bump_revision();
        }
        effects
    }

    pub(crate) fn on_item_prepared(
        &mut self,
        id: String,
        canonical_path: PathBuf,
        bookmark_b64: Option<String>,
        file_size: u64,
        is_dir: bool,
        export_path: Option<PathBuf>,
    ) -> Effects<PlatformCommand> {
        let Some(idx) = self.items.iter().position(|item| item.id() == id) else {
            return Effects::none();
        };
        if self.items[idx].as_file().is_none() {
            return Effects::none();
        }

        let normalized = normalize_path(&canonical_path);
        let target_key = normalized.to_string_lossy().into_owned();
        let decoded_bm = bookmark_b64.as_deref().and_then(decode_base64);
        let export_path = export_path.filter(|path| !path.as_os_str().is_empty());
        let before = self.items[idx].clone();

        // If canonicalization reveals this file duplicates another already-staged entry,
        // merge the fresh bookmark into the surviving entry and drop the duplicate.
        if let Some(dup_idx) = self
            .items
            .iter()
            .enumerate()
            .find(|(i, item)| {
                *i != idx
                    && item
                        .as_file()
                        .is_some_and(|file| file.identity_key() == target_key)
            })
            .map(|(i, _)| i)
        {
            if let Some(bm) = decoded_bm
                && let Some(file) = self.items[dup_idx].as_file_mut()
            {
                file.set_bookmark_bytes(Some(&bm));
            }
            if let Some(export_path) = export_path
                && let Some(file) = self.items[dup_idx].as_file_mut()
            {
                file.export_path = Some(export_path);
            }
            self.items.remove(idx);
            self.thumbnails.remove(&id);
            self.requested_thumbnails.remove(&id);
            self.clamp_page();
            self.reconcile_selection_after_removal(&id, idx);
            self.bump_revision();
            return Effects::one(PlatformCommand::SaveShelf(self.items.clone()));
        }

        if let Some(file) = self.items[idx].as_file_mut() {
            file.apply_resolved_metadata(normalized, decoded_bm, file_size, is_dir);
            if export_path.is_some() {
                file.export_path = export_path;
            }
        }
        if self.items[idx] == before {
            return Effects::none();
        }
        self.bump_revision();
        Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
    }

    pub(crate) fn on_item_invalidated(&mut self, id: &str) -> Effects<PlatformCommand> {
        self.remove_item_at_id(id)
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
        if !self
            .items
            .iter()
            .any(|item| item.id() == id && item.is_file())
        {
            return false;
        }
        let _ = self.thumbnails.insert(id, thumbnail);
        self.bump_revision();
        true
    }

    pub(crate) fn on_reveal_item(&self, id: &str) -> Effects<PlatformCommand> {
        let Some(file) = self.get(id).and_then(ShelfEntry::as_file) else {
            return Effects::none();
        };
        if file.is_offline() {
            return Effects::none();
        }
        Effects::one(PlatformCommand::RevealShelfItem {
            path: file.path.clone(),
            bookmark_b64: file.bookmark_b64.clone(),
        })
    }

    pub(crate) fn on_remove_item(&mut self, id: &str) -> Effects<PlatformCommand> {
        self.remove_item_at_id(id)
    }

    fn remove_item_at_id(&mut self, id: &str) -> Effects<PlatformCommand> {
        let Some(idx) = self.items.iter().position(|item| item.id() == id) else {
            return Effects::none();
        };
        self.items.remove(idx);
        self.thumbnails.remove(id);
        self.requested_thumbnails.remove(id);
        self.clamp_page();
        self.reconcile_selection_after_removal(id, idx);
        self.bump_revision();
        Effects::one(PlatformCommand::SaveShelf(self.items.clone()))
    }

    /// Deletes every selected entry in one pass with exactly one `SaveShelf` effect, then selects
    /// the neighbouring entry where the removed block started (the previous entry when the block
    /// ran to the end). Only staged references are removed; files on disk are never touched.
    pub(crate) fn on_remove_selection(&mut self) -> Effects<PlatformCommand> {
        if self.selection.is_empty() {
            return Effects::none();
        }
        let selected: HashSet<&str> = self.selection.ids.iter().map(String::as_str).collect();
        let Some(first_removed_idx) = self
            .items
            .iter()
            .position(|item| selected.contains(item.id()))
        else {
            let _ = self.retain_live_selection();
            return Effects::none();
        };
        let before = self.items.len();
        self.items.retain(|item| !selected.contains(item.id()));
        if self.items.len() == before {
            return Effects::none();
        }
        for id in &self.selection.ids {
            self.thumbnails.remove(id);
            self.requested_thumbnails.remove(id);
        }
        self.selection.clear();
        self.clamp_page();
        if !self.items.is_empty() {
            let neighbor = first_removed_idx.min(self.items.len() - 1);
            self.selection.replace(self.items[neighbor].id());
        }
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

    /// Hands every offline file entry to the adapter for a fresh probe. A reachable file comes
    /// back through `ShelfItemPrepared` (clearing the badge); a genuinely deleted one through
    /// `ShelfItemInvalidated`. An empty list emits nothing.
    pub(crate) fn revalidate_offline(&self) -> Effects<PlatformCommand> {
        let entries: Vec<ShelfEntry> = self
            .items
            .iter()
            .filter(|item| item.is_offline())
            .cloned()
            .collect();
        if entries.is_empty() {
            Effects::none()
        } else {
            Effects::one(PlatformCommand::RevalidateShelfItems(entries))
        }
    }

    /// Lazily requests QuickLook thumbnails for visible file items not cached or in-flight.
    /// Text snippets are skipped entirely (they have no thumbnail); offline files are skipped
    /// because Quick Look cannot read them.
    pub(crate) fn request_visible_thumbnails(&mut self) -> Effects<PlatformCommand> {
        let epoch = self.thumbnail_epoch;
        let start = (self.page * SHELF_PAGE_SIZE).min(self.items.len());
        let end = (start + SHELF_PAGE_SIZE).min(self.items.len());

        let mut effects = Effects::none();
        for item in &self.items[start..end] {
            let Some(file) = item.as_file() else {
                continue;
            };
            if file.is_offline() {
                continue;
            }
            if !self.thumbnails.contains(&file.id)
                && self.requested_thumbnails.insert(file.id.clone())
            {
                effects.push(PlatformCommand::RequestShelfThumbnail {
                    id: file.id.clone(),
                    path: file.path.clone(),
                    bookmark_b64: file.bookmark_b64.clone(),
                    epoch,
                });
            }
        }
        effects
    }

    /// Flushes 100% of cached thumbnails and advances `thumbnail_epoch` to fence stale async
    /// completions. Called on `DeepDormant` and `ForceDeepDormant`. Text entries are unaffected.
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

    /// Clears selections/highlights whose entries no longer exist. Returns `true` if changed.
    fn retain_live_selection(&mut self) -> bool {
        let mut changed = false;
        let before_highlights = self.highlighted_ids.len();
        self.highlighted_ids
            .retain(|id| self.items.iter().any(|item| item.id() == id));
        if self.highlighted_ids.len() != before_highlights {
            changed = true;
        }
        if self
            .selection
            .retain_live(|id| self.items.iter().any(|item| item.id() == id))
        {
            changed = true;
        }
        changed
    }

    /// After removing `removed_id` at index `removed_idx`, keeps the selection on live entries.
    /// When the removed entry was the only selected entry, its visual neighbour takes over; when
    /// other selected entries remain, they stay selected and the lead moves to the neighbour only
    /// if it was removed.
    fn reconcile_selection_after_removal(&mut self, removed_id: &str, removed_idx: usize) {
        let was_selected = self.selection.contains(removed_id);
        let was_lead = self.selection.lead() == Some(removed_id);
        let was_anchor = self.selection.anchor() == Some(removed_id);
        let _ = self.retain_live_selection();
        if !was_selected {
            return;
        }
        let neighbour = (!self.items.is_empty()).then(|| {
            self.items[removed_idx.min(self.items.len() - 1)]
                .id()
                .to_owned()
        });
        if self.selection.is_empty() {
            if let Some(neighbour) = neighbour {
                self.selection.replace(&neighbour);
            }
            return;
        }
        if was_lead
            && let Some(neighbour) = neighbour
            && self.selection.contains(&neighbour)
        {
            self.selection.lead = Some(neighbour);
        }
        if was_anchor {
            self.selection.anchor = self.selection.lead.clone();
        }
        let _ = self.retain_live_selection();
    }

    /// Keeps `ids` in visual shelf order after a Cmd-click insertion.
    fn sort_selection_by_item_order(&mut self) {
        order_selection_ids(&mut self.selection.ids, &self.items);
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

/// Sorts selected ids into visual item order using one position index.
///
/// A missing item keeps its earlier relative position at the end (`usize::MAX`); the stable
/// sort means repeated calls never reshuffle unknown ids. Building the map once avoids an
/// `items.iter().position()` scan per comparison.
fn order_selection_ids(ids: &mut [String], items: &[ShelfEntry]) {
    let positions: HashMap<&str, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.id(), index))
        .collect();
    ids.sort_by_key(|id| positions.get(id.as_str()).copied().unwrap_or(usize::MAX));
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

#[cfg(test)]
mod selection_order_tests {
    use super::*;

    fn entries(count: usize) -> Vec<ShelfEntry> {
        (0..count)
            .map(|index| ShelfEntry::from_path(format!("/Users/tester/Desktop/item-{index}.pdf")))
            .collect()
    }

    #[test]
    fn selection_ids_follow_visual_item_order_in_one_index_pass() {
        let items = entries(16);
        let mut ids = vec![
            items[15].id().to_owned(),
            String::from("missing-entry"),
            items[2].id().to_owned(),
            items[7].id().to_owned(),
        ];
        order_selection_ids(&mut ids, &items);
        assert_eq!(
            ids,
            vec![
                items[2].id().to_owned(),
                items[7].id().to_owned(),
                items[15].id().to_owned(),
                String::from("missing-entry"),
            ],
            "visual order wins; ids with no live item stay last in their prior order"
        );
    }

    #[test]
    fn retain_live_reports_a_change_only_when_a_selection_or_highlight_actually_moves() {
        let items = entries(3);
        let ids: Vec<String> = items.iter().map(|item| item.id().to_owned()).collect();
        let mut state = ShelfState {
            items,
            ..ShelfState::default()
        };
        state.selection.replace(&ids[1]);
        state.highlighted_ids.insert(ids[2].clone());
        assert!(
            !state.retain_live_selection(),
            "a live selection and highlight must not report a change"
        );
        assert_eq!(state.selection.lead(), Some(ids[1].as_str()));

        state.selection.ids.push(String::from("gone"));
        assert!(
            state.retain_live_selection(),
            "removing a stale selected id must report a change"
        );
        assert_eq!(state.selection.ids, vec![ids[1].clone()]);
    }
}
