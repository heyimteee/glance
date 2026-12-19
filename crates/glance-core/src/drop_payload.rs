//! Non-file-URL drop payloads: classification, image header limits, and the bounded
//! app-owned cache used to materialize file promises and pasteboard images.
//!
//! Nothing here decodes pixels. Images are validated from their PNG/TIFF headers before a
//! single byte is written, so malformed or oversized payloads never reach the UI thread or
//! the disk. The cache is bounded by entry count and total bytes, keeps Shelf-owned files
//! while they are referenced, and removes share-only files when the share ends.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::data_root::DataRoot;
use crate::diag::{self, Level};
use crate::shelf::{format_byte_size, normalize_path};

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum number of promised/image payloads accepted in one drag.
pub const MAX_DROP_PAYLOAD_ITEMS: usize = 16;

/// Maximum size of one promised file or pasteboard image (`64 MiB`).
pub const MAX_DROP_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Maximum combined size of one promised-file batch (`128 MiB`).
pub const MAX_DROP_PAYLOAD_TOTAL_BYTES: usize = 128 * 1024 * 1024;

/// Maximum width or height accepted for pasteboard images.
pub const MAX_DROP_IMAGE_DIMENSION: u32 = 8192;

/// Maximum pixel count accepted for pasteboard images (`40 MP`).
pub const MAX_DROP_IMAGE_PIXELS: u64 = 40_000_000;

/// Maximum materialized files retained on disk at once.
pub const DROP_CACHE_MAX_ENTRIES: usize = 32;

/// Maximum total materialized bytes retained on disk (`256 MiB`).
pub const DROP_CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;

/// Pasteboard payload family selected for a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPayloadKind {
    /// Finder file URLs (`public.file-url` / `NSFilenamesPboardType`).
    FileUrls,
    /// Promised files (`NSFilePromiseReceiver` pasteboard types).
    FilePromises,
    /// Raw PNG or TIFF image data already on the pasteboard.
    Image(ImageFormat),
    /// Text, remote URLs, or anything else Glance does not accept.
    Unsupported,
}

/// Supported raw image encodings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Tiff,
}

impl ImageFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Tiff => "tiff",
        }
    }
}

/// Classifies pasteboard types in priority order: file URLs, then file promises, then PNG,
/// then TIFF. Reading a file URL is cheapest; promises beat raw images so providers can
/// deliver their original file instead of a re-encoded bitmap.
pub fn classify_payload_types(types: &[String]) -> DropPayloadKind {
    let has = |wanted: &str| types.iter().any(|t| t == wanted);

    if has("public.file-url") || has("NSFilenamesPboardType") {
        return DropPayloadKind::FileUrls;
    }
    if has("com.apple.pasteboard.promised-file-content-type")
        || has("Apple files promise pasteboard type")
        || has("NSFilesPromisePboardType")
    {
        return DropPayloadKind::FilePromises;
    }
    if has("public.png") {
        return DropPayloadKind::Image(ImageFormat::Png);
    }
    if has("public.tiff") {
        return DropPayloadKind::Image(ImageFormat::Tiff);
    }
    DropPayloadKind::Unsupported
}

/// Whether an image clipboard carries the screenshot tool's explicit marker.
///
/// AppKit adds its legacy `NSImage` flavors (`NeXT TIFF v4.0 pasteboard type`,
/// `Apple PNG pasteboard type`) to **any** image it writes, so those types say nothing about
/// the source and every AppKit-written image must stay "Pasted Image". Only the screenshot
/// tool's own `com.apple.screencapture` marker is decisive; no textual/source companion can
/// turn a generic image copy into a screenshot.
pub fn looks_like_screenshot(types: &[String]) -> bool {
    types.iter().any(|value| value == "com.apple.screencapture")
}

/// Limits applied to one drop payload before any materialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropPayloadLimits {
    pub max_items: usize,
    pub max_item_bytes: usize,
    pub max_total_bytes: usize,
    pub max_image_dimension: u32,
    pub max_image_pixels: u64,
}

impl Default for DropPayloadLimits {
    fn default() -> Self {
        Self {
            max_items: MAX_DROP_PAYLOAD_ITEMS,
            max_item_bytes: MAX_DROP_PAYLOAD_BYTES,
            max_total_bytes: MAX_DROP_PAYLOAD_TOTAL_BYTES,
            max_image_dimension: MAX_DROP_IMAGE_DIMENSION,
            max_image_pixels: MAX_DROP_IMAGE_PIXELS,
        }
    }
}

/// Dimensions and encoding read from an image header, without decoding pixel data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageProbe {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
}

impl ImageProbe {
    pub const fn pixels(&self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// Why a payload was refused. Messages are short, user-facing, and independent of locale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropPayloadError {
    TooManyItems {
        limit: usize,
    },
    TooLarge {
        limit_bytes: usize,
    },
    MalformedImage(&'static str),
    ImageTooLarge {
        width: u32,
        height: u32,
    },
    CacheFull {
        max_entries: usize,
        max_bytes: usize,
    },
    Inaccessible,
    NotAFile,
    Unsupported,
    Io(String),
}

impl DropPayloadError {
    /// Compact message suitable for the notch's bounded status badge.
    pub fn message(&self) -> String {
        match self {
            Self::TooManyItems { limit } => format!("Too many items (max {limit})"),
            Self::TooLarge { limit_bytes } => {
                format!(
                    "Payload too large (max {})",
                    format_byte_size(*limit_bytes as u64)
                )
            }
            Self::MalformedImage(reason) => {
                format!("That image can’t be dropped ({reason})")
            }
            Self::ImageTooLarge { width, height } => {
                format!("Image too large ({width}×{height})")
            }
            Self::CacheFull {
                max_entries,
                max_bytes,
            } => format!(
                "Drop cache full (max {max_entries} files / {})",
                format_byte_size(*max_bytes as u64)
            ),
            Self::Inaccessible => String::from("That file can’t be read"),
            Self::NotAFile => String::from("Only files can be dropped"),
            Self::Unsupported => String::from("That drag isn’t supported"),
            Self::Io(_) => String::from("Couldn’t save the dropped file"),
        }
    }
}

impl fmt::Display for DropPayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for DropPayloadError {}

/// Reads a PNG or TIFF header and enforces byte, dimension, and pixel limits.
///
/// No pixel data is decoded. A malformed header is rejected before the caller writes
/// anything to disk.
pub fn probe_image(data: &[u8]) -> Result<ImageProbe, DropPayloadError> {
    probe_image_with_limits(data, &DropPayloadLimits::default())
}

/// [`probe_image`] with explicit limits (used by tests and future preferences).
pub fn probe_image_with_limits(
    data: &[u8],
    limits: &DropPayloadLimits,
) -> Result<ImageProbe, DropPayloadError> {
    if data.len() > limits.max_item_bytes {
        return Err(DropPayloadError::TooLarge {
            limit_bytes: limits.max_item_bytes,
        });
    }
    let probe = if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        probe_png(data)?
    } else if data.starts_with(b"II") || data.starts_with(b"MM") {
        probe_tiff(data)?
    } else {
        return Err(DropPayloadError::MalformedImage("unknown image format"));
    };

    if probe.width == 0 || probe.height == 0 {
        return Err(DropPayloadError::MalformedImage("zero image dimension"));
    }
    if probe.width > limits.max_image_dimension || probe.height > limits.max_image_dimension {
        return Err(DropPayloadError::ImageTooLarge {
            width: probe.width,
            height: probe.height,
        });
    }
    if probe.pixels() > limits.max_image_pixels {
        return Err(DropPayloadError::ImageTooLarge {
            width: probe.width,
            height: probe.height,
        });
    }
    Ok(probe)
}

fn probe_png(data: &[u8]) -> Result<ImageProbe, DropPayloadError> {
    // Signature (8) + IHDR length (4) + "IHDR" (4) + width/height (8).
    if data.len() < 24 {
        return Err(DropPayloadError::MalformedImage("truncated PNG header"));
    }
    let chunk_len = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    if chunk_len != 13 || &data[12..16] != b"IHDR" {
        return Err(DropPayloadError::MalformedImage("missing PNG IHDR"));
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Ok(ImageProbe {
        format: ImageFormat::Png,
        width,
        height,
    })
}

fn probe_tiff(data: &[u8]) -> Result<ImageProbe, DropPayloadError> {
    if data.len() < 8 {
        return Err(DropPayloadError::MalformedImage("truncated TIFF header"));
    }
    let little = data.starts_with(b"II");
    let read_u16 = |bytes: &[u8]| -> u16 {
        if little {
            u16::from_le_bytes([bytes[0], bytes[1]])
        } else {
            u16::from_be_bytes([bytes[0], bytes[1]])
        }
    };
    let read_u32 = |bytes: &[u8]| -> u32 {
        if little {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        } else {
            u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        }
    };

    let magic = read_u16(&data[2..4]);
    if magic != 42 {
        // BigTIFF (43) and unknown variants are not accepted by the bounded reader.
        return Err(DropPayloadError::MalformedImage("unsupported TIFF variant"));
    }
    let ifd_offset = read_u32(&data[4..8]) as usize;
    if ifd_offset == 0 || ifd_offset + 2 > data.len() {
        return Err(DropPayloadError::MalformedImage("missing TIFF directory"));
    }
    let count = read_u16(&data[ifd_offset..ifd_offset + 2]) as usize;
    let entries_start = ifd_offset + 2;
    if count > 4096 || entries_start + count.saturating_mul(12) > data.len() {
        return Err(DropPayloadError::MalformedImage("truncated TIFF directory"));
    }

    let mut width = None;
    let mut height = None;
    for index in 0..count {
        let entry = entries_start + index * 12;
        let tag = read_u16(&data[entry..entry + 2]);
        let kind = read_u16(&data[entry + 2..entry + 4]);
        let value_count = read_u32(&data[entry + 4..entry + 8]);
        if value_count == 0 {
            continue;
        }
        let value_bytes = &data[entry + 8..entry + 12];
        let value = match kind {
            3 => u32::from(read_u16(&value_bytes[..2])),
            4 => read_u32(value_bytes),
            _ => continue,
        };
        match tag {
            256 => width = Some(value),
            257 => height = Some(value),
            _ => {}
        }
    }

    match (width, height) {
        (Some(width), Some(height)) => Ok(ImageProbe {
            format: ImageFormat::Tiff,
            width,
            height,
        }),
        _ => Err(DropPayloadError::MalformedImage("missing TIFF dimensions")),
    }
}

/// Whether a materialized cache entry is owned by the Shelf (must survive for reveal) or by a
/// share (removed when the share ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropCacheRetention {
    Retained,
    Transient,
}

/// The platform's recoverable Trash for Glance-owned payloads (spec #88 decision 9).
///
/// Removing a pasted image, a received file promise, or the oldest item evicted by the Shelf cap
/// must not destroy the user's only copy. The Drop Cache hands unreferenced payloads to this
/// seam instead of unlinking them. The product adapter is macOS `NSFileManager`; core tests use
/// a recording fake, so no test ever touches a real Trash.
pub trait PayloadTrash {
    /// Moves `path` to the user's Trash under `friendly_name` (a human file name such as
    /// `Screenshot.png` or `Quarterly Report.pdf`, never a content hash).
    ///
    /// On `Ok`, `path` must no longer exist and the payload must be recoverable by the user. On
    /// `Err`, the implementation must leave the payload in place so a later collection retries;
    /// it is never deleted as a fallback.
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError>;
}

/// Why a [`PayloadTrash`] could not move a payload.
///
/// `detail` can contain an absolute path or a file name, so it is diagnostic-only and is never
/// written to the log; [`TrashError::kind`] and [`TrashError::code`] are the stable fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashError {
    /// Stable category for the log (`appkit`, `io`, `test`).
    pub kind: &'static str,
    /// Platform error code when the OS supplied one.
    pub code: Option<i64>,
    /// Human detail for developers; never logged.
    pub detail: String,
}

impl TrashError {
    pub fn new(kind: &'static str, detail: impl Into<String>) -> Self {
        Self {
            kind,
            code: None,
            detail: detail.into(),
        }
    }

    pub fn with_code(kind: &'static str, code: i64, detail: impl Into<String>) -> Self {
        Self {
            kind,
            code: Some(code),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for TrashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.detail)
    }
}

/// Disk bounds for the app-owned drop cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropCacheLimits {
    pub max_entries: usize,
    pub max_bytes: usize,
    pub max_item_bytes: usize,
}

impl Default for DropCacheLimits {
    fn default() -> Self {
        Self {
            max_entries: DROP_CACHE_MAX_ENTRIES,
            max_bytes: DROP_CACHE_MAX_BYTES,
            max_item_bytes: MAX_DROP_PAYLOAD_BYTES,
        }
    }
}

#[derive(Clone, Debug)]
struct DropCacheEntry {
    path: PathBuf,
    bytes: usize,
    retention: DropCacheRetention,
    share_pending: bool,
    /// `true` when the one-time adoption scan found this file on disk. Only an adopted payload
    /// may leave the cache to enforce the bound; a payload this session wrote may belong to the
    /// live Shelf and is collected only by [`DropCache::retain_only_except`].
    adopted: bool,
    /// Human title used if this payload is ever sent to the Trash.
    friendly_name: String,
}

/// Bounded, app-owned cache for promised files and pasteboard images.
///
/// The cache never runs a timer or scans on idle. Disk work happens only when a payload is
/// materialized, a share ends, or the Shelf's persisted item set changes.
#[derive(Clone, Debug)]
pub struct DropCache {
    root: PathBuf,
    limits: DropCacheLimits,
    entries: Vec<DropCacheEntry>,
    next_seq: u64,
    prepared: bool,
}

impl DropCache {
    pub fn new(root: impl Into<PathBuf>, limits: DropCacheLimits) -> Self {
        Self {
            root: root.into(),
            limits: DropCacheLimits {
                max_entries: limits.max_entries.max(1),
                max_bytes: limits.max_bytes.max(1),
                max_item_bytes: limits.max_item_bytes.max(1),
            },
            entries: Vec::new(),
            next_seq: 0,
            prepared: false,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub const fn limits(&self) -> DropCacheLimits {
        self.limits
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    /// Materializes raw bytes with a sanitized hint name and extension.
    pub fn materialize_bytes(
        &mut self,
        name_hint: &str,
        extension: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        self.validate_item_size(data.len())?;
        self.prepare()?;
        self.ensure_capacity(data.len())?;

        let name = sanitize_file_name(name_hint, extension);
        let path = self.next_path(&name);
        self.write_atomic(&path, data)
            .map_err(|err| DropPayloadError::Io(format!("write {}: {err}", path.display())))?;
        self.entries.push(DropCacheEntry {
            path: path.clone(),
            bytes: data.len(),
            retention,
            share_pending: false,
            adopted: false,
            friendly_name: name,
        });
        Ok(path)
    }

    /// Validates a raw PNG/TIFF payload and materializes it exactly once.
    pub fn materialize_image(
        &mut self,
        name_hint: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        let probe = probe_image(data)?;
        self.materialize_bytes(name_hint, probe.format.extension(), data, retention)
    }

    /// Validates a raw PNG/TIFF payload and materializes it under a content-addressed name.
    ///
    /// The same bytes always resolve to the same cache path, within a run and after a
    /// relaunch, so pasting one image twice stages one file. A copy that was only backing an
    /// AirDrop share is promoted to Shelf ownership when the Shelf pastes the same bytes, so
    /// the share ending cannot delete a file the Shelf still references.
    pub fn materialize_image_content_addressed(
        &mut self,
        name_hint: &str,
        data: &[u8],
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        let probe = probe_image(data)?;
        self.prepare()?;

        let digest = content_digest(data);
        let extension = probe.format.extension();
        let name = sanitize_file_name(&format!("{name_hint} {digest:016x}"), extension);
        // The Trash keeps the human title; the content hash exists only to dedupe the cache.
        let friendly_name = sanitize_file_name(name_hint, extension);
        let path = self.root.join(name);

        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.path == path) {
            entry.bytes = data.len();
            if retention == DropCacheRetention::Retained {
                entry.retention = DropCacheRetention::Retained;
                entry.share_pending = false;
                entry.friendly_name = friendly_name;
            }
            return Ok(path);
        }

        self.validate_item_size(data.len())?;
        self.ensure_capacity(data.len())?;
        // `prepare` tracks every file it keeps; a same-named file that is not tracked can only
        // be a stale artifact, so replace it with the validated bytes.
        remove_file_if_present(&path);
        self.write_atomic(&path, data)
            .map_err(|err| DropPayloadError::Io(format!("write {}: {err}", path.display())))?;
        self.entries.push(DropCacheEntry {
            path: path.clone(),
            bytes: data.len(),
            retention,
            share_pending: false,
            adopted: false,
            friendly_name,
        });
        Ok(path)
    }

    /// Moves a promised file into the cache. Directories are rejected so the byte bound is
    /// meaningful; oversized files are refused before the source is touched.
    pub fn materialize_file(
        &mut self,
        source: &Path,
        retention: DropCacheRetention,
    ) -> Result<PathBuf, DropPayloadError> {
        let meta = fs::metadata(source).map_err(|_| DropPayloadError::Inaccessible)?;
        if !meta.is_file() {
            return Err(DropPayloadError::NotAFile);
        }
        let bytes = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        self.validate_item_size(bytes)?;
        self.prepare()?;
        self.ensure_capacity(bytes)?;

        let hint = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Dropped File");
        let name = sanitize_file_name(hint, "");
        let path = self.next_path(&name);
        move_file(source, &path).map_err(|_| DropPayloadError::Inaccessible)?;

        self.entries.push(DropCacheEntry {
            path: path.clone(),
            bytes,
            retention,
            share_pending: false,
            adopted: false,
            friendly_name: name,
        });
        Ok(path)
    }

    /// Marks transient entries that back the current share so a terminal share event can
    /// remove them. Retained Shelf files are never marked or removed by sharing.
    pub fn mark_share_pending(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let wanted: HashSet<PathBuf> = paths.iter().map(|path| path_key(path)).collect();
        let mut marked = Vec::new();
        for entry in &mut self.entries {
            if entry.retention == DropCacheRetention::Transient
                && wanted.contains(&path_key(&entry.path))
            {
                entry.share_pending = true;
                marked.push(entry.path.clone());
            }
        }
        marked
    }

    /// Removes files handed to a share after it completes, fails, or is cancelled.
    pub fn release_share_pending(&mut self) -> usize {
        self.release_where(|entry| entry.share_pending)
    }

    /// Removes every share-only entry (startup/quit cleanup).
    pub fn release_transient(&mut self) -> usize {
        self.release_where(|entry| entry.retention == DropCacheRetention::Transient)
    }

    /// Sends retained cache payloads that are no longer referenced by the persisted Shelf to the
    /// user's Trash.
    ///
    /// Paths outside this cache are ignored, entries backing an active share are kept, and a
    /// payload whose trash operation fails stays in the cache for a later retry (it is never
    /// unlinked as a fallback). Returns how many payloads left the cache.
    pub fn retain_only_except(
        &mut self,
        keep: &[PathBuf],
        protected: &[PathBuf],
        trash: &dyn PayloadTrash,
    ) -> usize {
        let keep: HashSet<PathBuf> = keep.iter().map(|path| path_key(path)).collect();
        let protected: HashSet<PathBuf> = protected.iter().map(|path| path_key(path)).collect();
        self.trash_where(
            |entry| {
                entry.retention == DropCacheRetention::Retained
                    && !entry.share_pending
                    && !keep.contains(&path_key(&entry.path))
                    && !protected.contains(&path_key(&entry.path))
            },
            trash,
        )
    }

    /// Adopts the payload files a previous session left in the cache and enforces the cache
    /// bound without ever unlinking a payload.
    ///
    /// Every file found on disk becomes a retained entry. When the cache is over
    /// [`DropCacheLimits`], an adopted payload is moved to `trash` under its human name only when
    /// it is neither in `keep` (the payloads the persisted Shelf references) nor in `protected`
    /// (every payload that predates a session that did not load a valid `shelf.json`). A refused
    /// Trash logs `shelf.trash_failed`, keeps the payload, and leaves the cache over bound; it is
    /// never unlinked as a fallback.
    ///
    /// The product calls this once after the startup load, before the first materialization. The
    /// lazy [`Self::prepare`] path only adopts, so skipping this call can never destroy a payload.
    pub fn adopt_preexisting_payloads(
        &mut self,
        keep: &[PathBuf],
        protected: &[PathBuf],
        trash: &dyn PayloadTrash,
    ) -> Result<usize, DropPayloadError> {
        self.prepare()?;
        let keep: HashSet<PathBuf> = keep.iter().map(|path| path_key(path)).collect();
        let protected: HashSet<PathBuf> = protected.iter().map(|path| path_key(path)).collect();
        let mut removed = 0;
        let mut index = 0;
        while index < self.entries.len() && self.over_bound() {
            let entry = &self.entries[index];
            let evictable = entry.adopted
                && !entry.share_pending
                && !keep.contains(&path_key(&entry.path))
                && !protected.contains(&path_key(&entry.path));
            if !evictable {
                index += 1;
                continue;
            }
            let (path, friendly_name) = (entry.path.clone(), entry.friendly_name.clone());
            if !path.exists() {
                // The payload disappeared between the scan and this eviction.
                self.entries.remove(index);
                removed += 1;
                continue;
            }
            match trash.trash(&path, &friendly_name) {
                Ok(()) => {
                    self.entries.remove(index);
                    removed += 1;
                }
                Err(error) => {
                    log_trash_failed(&path, &friendly_name, &error);
                    index += 1;
                }
            }
        }
        Ok(removed)
    }

    /// Removes one entry by path (partial promise batches and explicit cleanup).
    pub fn remove(&mut self, path: &Path) -> bool {
        let key = path_key(path);
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| path_key(&entry.path) == key)
        else {
            return false;
        };
        self.remove_index(index);
        true
    }

    /// Deletes every tracked file and clears the in-memory entry list.
    pub fn clear(&mut self) -> usize {
        let count = self.entries.len();
        for entry in self.entries.drain(..) {
            remove_file_if_present(&entry.path);
        }
        count
    }

    fn over_bound(&self) -> bool {
        self.entries.len() > self.limits.max_entries || self.total_bytes() > self.limits.max_bytes
    }

    fn validate_item_size(&self, bytes: usize) -> Result<(), DropPayloadError> {
        if bytes > self.limits.max_item_bytes {
            return Err(DropPayloadError::TooLarge {
                limit_bytes: self.limits.max_item_bytes,
            });
        }
        Ok(())
    }

    fn ensure_capacity(&mut self, additional_bytes: usize) -> Result<(), DropPayloadError> {
        loop {
            let fits_entries = self.entries.len() < self.limits.max_entries;
            let fits_bytes =
                self.total_bytes().saturating_add(additional_bytes) <= self.limits.max_bytes;
            if fits_entries && fits_bytes {
                return Ok(());
            }
            // Only share-only payloads are evictable; a Shelf-owned promise must remain
            // revealable until the Shelf item is removed.
            let Some(index) = self
                .entries
                .iter()
                .position(|e| e.retention == DropCacheRetention::Transient && !e.share_pending)
            else {
                return Err(DropPayloadError::CacheFull {
                    max_entries: self.limits.max_entries,
                    max_bytes: self.limits.max_bytes,
                });
            };
            self.remove_index(index);
        }
    }

    fn release_where(&mut self, predicate: impl Fn(&DropCacheEntry) -> bool) -> usize {
        let mut removed = 0;
        let mut index = 0;
        while index < self.entries.len() {
            if predicate(&self.entries[index]) {
                self.remove_index(index);
                removed += 1;
            } else {
                index += 1;
            }
        }
        removed
    }

    /// Removes matching entries only after the Trash accepted them.
    ///
    /// A failed trash operation logs `shelf.trash_failed` and leaves the entry (and its file) in
    /// place, so the next collection retries instead of destroying the only copy.
    fn trash_where(
        &mut self,
        predicate: impl Fn(&DropCacheEntry) -> bool,
        trash: &dyn PayloadTrash,
    ) -> usize {
        let mut removed = 0;
        let mut index = 0;
        while index < self.entries.len() {
            if !predicate(&self.entries[index]) {
                index += 1;
                continue;
            }
            let (path, friendly_name) = {
                let entry = &self.entries[index];
                (entry.path.clone(), entry.friendly_name.clone())
            };
            if !path.exists() {
                // The payload is already gone (a partial batch, or the user emptied the cache).
                self.entries.remove(index);
                removed += 1;
                continue;
            }
            match trash.trash(&path, &friendly_name) {
                Ok(()) => {
                    self.entries.remove(index);
                    removed += 1;
                }
                Err(error) => {
                    log_trash_failed(&path, &friendly_name, &error);
                    index += 1;
                }
            }
        }
        removed
    }

    fn remove_index(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        let entry = self.entries.remove(index);
        remove_file_if_present(&entry.path);
    }

    fn next_path(&mut self, name: &str) -> PathBuf {
        loop {
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            let path = self.root.join(format!("{seq:04}-{name}"));
            if !path.exists() {
                return path;
            }
        }
    }

    fn write_atomic(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("drop");
        let tmp_seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .root
            .join(format!(".{file_name}.{}.{tmp_seq}.tmp", std::process::id()));
        let result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            file.write_all(data)?;
            file.flush()?;
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            remove_file_if_present(&tmp);
        }
        result
    }

    /// Lazily scans the cache root once, removing interrupted pending directories and temporary
    /// files, and adopting every payload left by an earlier run.
    ///
    /// The scan never enforces the byte/count bound: without a [`PayloadTrash`] and the session's
    /// protected set it cannot tell whether a file is still referenced. A caller that wants the
    /// bound enforced calls [`Self::adopt_preexisting_payloads`] after the startup load.
    fn prepare(&mut self) -> Result<(), DropPayloadError> {
        if self.prepared {
            return Ok(());
        }
        self.prepared = true;
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Ok(());
        };

        struct Existing {
            path: PathBuf,
            name: String,
            bytes: usize,
            modified: std::time::SystemTime,
        }
        let mut existing = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".pending-") {
                if path.is_dir() {
                    fs::remove_dir_all(&path).ok();
                }
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if name.starts_with('.') && name.ends_with(".tmp") {
                remove_file_if_present(&path);
                continue;
            }
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            existing.push(Existing {
                path,
                name: name.into_owned(),
                bytes: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                modified,
            });
        }
        existing.sort_by_key(|entry| entry.modified);

        for entry in existing {
            self.next_seq = self.next_seq.wrapping_add(1);
            self.entries.push(DropCacheEntry {
                path: entry.path,
                bytes: entry.bytes,
                retention: DropCacheRetention::Retained,
                share_pending: false,
                adopted: true,
                friendly_name: friendly_name_from_cache_file(&entry.name),
            });
        }
        Ok(())
    }
}

/// Lists the top-level payload files in `root`, the app-owned cache directory.
///
/// Exports, promise staging directories, atomic temp files and other dot-files are not
/// payloads. A missing root is an empty list; an unreadable root is `None`, which callers
/// treat as "unknown, protect everything" rather than "empty".
pub fn drop_cache_payload_files_in(root: &Path) -> Option<Vec<PathBuf>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            files.push(entry.path());
        }
    }
    files.sort();
    Some(files)
}

/// Computes Glance's app-owned drop cache directory under `home`:
/// `<home>/Library/Application Support/Glance/Drop Cache`.
pub fn drop_cache_path_for_home(home: &Path) -> PathBuf {
    home.join("Library")
        .join("Application Support")
        .join("Glance")
        .join("Drop Cache")
}

/// Resolves the Drop Cache directory for the running identity.
///
/// The production bundle keeps `~/Library/Application Support/Glance/Drop Cache`; dev bundles
/// and harnesses resolve through [`DataRoot`]. `None` only when the data root is unavailable.
pub fn default_drop_cache_path() -> Option<PathBuf> {
    DataRoot::resolve().ok().map(|root| root.drop_cache_dir())
}

/// Makes a pasteboard-provided name safe for a top-level cache file.
pub fn sanitize_file_name(name_hint: &str, extension: &str) -> String {
    let base = Path::new(name_hint)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Dropped File");
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    while cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    if cleaned.trim().is_empty() {
        cleaned = String::from("Dropped File");
    }
    if cleaned.chars().count() > 80 {
        cleaned = cleaned.chars().take(80).collect();
    }
    let extension: String = extension
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if !extension.is_empty() {
        let suffix = format!(".{extension}");
        if !cleaned.to_ascii_lowercase().ends_with(&suffix) {
            cleaned.push_str(&suffix);
        }
    }
    cleaned
}

fn path_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path))
}

/// The human name hidden inside a cache file name.
///
/// Sequential payloads carry a `NNNN-` cache prefix (`0002-Quarterly Report.pdf`) and
/// content-addressed images carry a 16-hex digest before the extension
/// (`Screenshot 0123456789abcdef.png`). Both are cache bookkeeping; the Trash shows the name the
/// user saw. A payload created by this process stores its friendly name directly, so this is
/// only the adoption path for files left by an earlier session.
fn friendly_name_from_cache_file(cache_name: &str) -> String {
    let file_name = Path::new(cache_name)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(cache_name);
    let without_sequence = match file_name.split_once('-') {
        Some((prefix, rest))
            if !prefix.is_empty() && prefix.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            rest
        }
        _ => file_name,
    };
    let path = Path::new(without_sequence);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let extension = path.extension().and_then(|extension| extension.to_str());
    if let Some((base, digest)) = stem.rsplit_once(' ')
        && !base.is_empty()
        && digest.len() == 16
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return match extension {
            Some(extension) => format!("{base}.{extension}"),
            None => base.to_owned(),
        };
    }
    without_sequence.to_owned()
}

/// Stable content key for a materialized image (FNV-1a 64). This only has to avoid accidental
/// collisions in Glance's own cache, not resist an attacker, so a dependency-free hash is
/// enough. Unlike `DefaultHasher`, it is stable across toolchains and launches.
fn content_digest(data: &[u8]) -> u64 {
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        digest ^= u64::from(*byte);
        digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
    }
    digest
}

fn remove_file_if_present(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
}

/// One log line for a payload the Trash refused. The path and the friendly name are personal
/// content, so they are hashed; the stable kind/code fields are enough to diagnose the failure.
fn log_trash_failed(path: &Path, friendly_name: &str, error: &TrashError) {
    let mut event = diag::event(Level::Warn, "shelf.trash_failed").field("kind", error.kind);
    if let Some(code) = error.code {
        event = event.field("code", code);
    }
    event
        .private("path", path.display().to_string())
        .private("friendly_name", friendly_name)
        .emit();
}

fn move_file(source: &Path, destination: &Path) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Cross-device promise destinations: copy then remove the staging file.
            let result = fs::copy(source, destination).map(|_| ());
            if result.is_ok() {
                remove_file_if_present(source);
            } else {
                remove_file_if_present(destination);
            }
            result
        }
    }
}
