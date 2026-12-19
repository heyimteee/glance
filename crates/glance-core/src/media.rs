//! Pure domain models, elapsed-time math, bounded `<= 180×180 px` (`<= 126 KB`) artwork
//! decoding, and `16×16` OKLCH accent color extraction for Glance's Music live activity.
//!
//! Zero OS, FFI, GPU, or CoreImage dependencies (`#![forbid(unsafe_code)]`).

use std::fmt;
use std::io::Cursor;
use std::time::Duration;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageReader, Limits, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::effect::Effects;
use crate::media_adapter::MediaHelperInfo;
use crate::platform::PlatformCommand;

pub use crate::media_artwork::{
    ARTWORK_RECENT_CACHE_CAP, ArtworkDeliveryDedupe, ArtworkKey, ArtworkStore, FallbackCover,
    MediaIdentity, StoredArtwork, generated_fallback_cover,
};
pub use crate::media_clock::{
    CONTENT_DURATION_TOLERANCE, DEFAULT_CLOCK_DRIFT_TOLERANCE, PlaybackClock, PlaybackContent,
    PlaybackObservation, PlaybackObservationAge, clamp_playback_rate,
};

/// Default pause idle grace window before a paused music compact pill returns to Tier 0 Dormant.
pub const DEFAULT_PAUSE_IDLE_GRACE: Duration = Duration::from_secs(5);

/// Hard pixel dimension cap for decoded album artwork (`<= 180 px`, 16-pixel aligned so
/// `176 × 176 × 4 = 123,904` bytes stays strictly under `126 KB` in both decimal and binary KiB).
pub const ARTWORK_MAX_DIM: u32 = 176;

/// Hard byte cap (`126 KiB`) for decoded straight-alpha RGBA8 artwork buffers.
pub const ARTWORK_MAX_BYTES: usize = 126 * 1024;

/// Hard cap on encoded artwork bytes accepted before any decode (16 MiB).
pub const ARTWORK_MAX_ENCODED_BYTES: usize = 16 * 1024 * 1024;

/// Largest source dimension accepted before decode. Covers are downsampled to
/// [`ARTWORK_MAX_DIM`], so accepting an extremely large decompression-bomb header buys
/// nothing and risks unbounded decoder allocation.
pub const ARTWORK_MAX_SOURCE_DIM: u32 = 4_096;

/// Largest decoder working allocation accepted while reading a cover (64 MiB).
pub const ARTWORK_MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;

/// Downsample dimension (`16 × 16 × 4 = 1 KB`) used for OKLCH accent color extraction.
pub const ACCENT_SAMPLE_DIM: u32 = 16;

/// Native or opt-in media playback source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaProvider {
    AppleMusic,
    Spotify,
    MediaRemote,
}

impl MediaProvider {
    /// macOS bundle identifier used to guard AppleScript queries via `NSRunningApplication`.
    pub const fn bundle_id(self) -> Option<&'static str> {
        match self {
            Self::AppleMusic => Some("com.apple.Music"),
            Self::Spotify => Some("com.spotify.client"),
            Self::MediaRemote => None,
        }
    }

    /// Short human-readable provider label displayed inside the expanded player.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AppleMusic => "Apple Music",
            Self::Spotify => "Spotify",
            Self::MediaRemote => "Now Playing",
        }
    }
}

/// Active playback state reported by a media provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Paused,
    Playing,
}

/// Repeat mode supported by Apple Music, Spotify, and MediaRemote transport controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    /// Cycles `Off -> All -> One -> Off`.
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

/// Transport control commands dispatched across the `PlatformBridge` seam.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaCommand {
    PlayPause,
    Play,
    Pause,
    NextTrack,
    PreviousTrack,
    Seek { position_secs: f64 },
    ToggleShuffle,
    CycleRepeat,
}

/// `MRMediaRemoteSendCommand` code that advances the shuffle mode (`kMRAdvanceShuffleMode`).
pub const MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND: i32 = 7;
/// `MRMediaRemoteSendCommand` code that advances the repeat mode (`kMRAdvanceRepeatMode`).
pub const MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND: i32 = 6;

impl MediaCommand {
    /// The `MRMediaRemoteSendCommand` code for this command, when it has one.
    ///
    /// Shuffle and repeat use the advance commands (`7`/`6`) so the player cycles its own
    /// states; there is no hardcoded mode. Seek has no command code (it uses
    /// `MRMediaRemoteSetElapsedTime` instead).
    pub const fn media_remote_command_code(self) -> Option<i32> {
        Some(match self {
            Self::Play => 0,
            Self::Pause => 1,
            Self::PlayPause => 2,
            Self::NextTrack => 4,
            Self::PreviousTrack => 5,
            Self::ToggleShuffle => MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND,
            Self::CycleRepeat => MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND,
            Self::Seek { .. } => return None,
        })
    }
}

/// Whether a native (Apple Music/Spotify) transport command must be followed by an immediate
/// re-query once it settles, so the UI reflects the player's new state (notably shuffle and
/// repeat) instead of waiting for a distributed notification or poll.
pub const fn post_command_refresh_required(
    provider: MediaProvider,
    _command: MediaCommand,
) -> bool {
    matches!(provider, MediaProvider::AppleMusic | MediaProvider::Spotify)
}

/// Perceptual OKLCH accent color extracted from a `16×16` album art sample.
///
/// Enforces a readability brightness floor (`l >= 0.56`) so dark or near-black album
/// covers still yield a visible ambient radial tint and compact spectrum color on `#000000`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OklchAccent {
    /// Perceptual lightness (`0.0..=1.0`).
    pub l: f32,
    /// Perceptual chroma (`>= 0.0`).
    pub c: f32,
    /// Hue angle in degrees (`0.0..360.0`).
    pub h_deg: f32,
}

impl OklchAccent {
    /// Subtle neutral cool-slate fallback when artwork is absent or monochrome.
    pub const DEFAULT_NEUTRAL: Self = Self {
        l: 0.72,
        c: 0.02,
        h_deg: 245.0,
    };

    pub const fn new(l: f32, c: f32, h_deg: f32) -> Self {
        Self { l, c, h_deg }
    }

    /// Converts this OKLCH color into clamped linear sRGB `[r, g, b]` (`0.0..=1.0`),
    /// ready for Rune's linear `Color { r, g, b, a }`.
    pub fn to_linear_rgb(self) -> [f32; 3] {
        let h_rad = self.h_deg.to_radians();
        let a = self.c * h_rad.cos();
        let b = self.c * h_rad.sin();

        let l_ = self.l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = self.l - 0.105_561_35 * a - 0.063_854_17 * b;
        let s_ = self.l - 0.089_484_18 * a - 1.291_485_5 * b;

        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;

        let r = (4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s).clamp(0.0, 1.0);
        let g = (-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s).clamp(0.0, 1.0);
        let b = (-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s).clamp(0.0, 1.0);
        [r, g, b]
    }
}

impl Default for OklchAccent {
    fn default() -> Self {
        Self::DEFAULT_NEUTRAL
    }
}

/// Snapshot of the currently tracked media item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaTrack {
    pub provider: MediaProvider,
    /// Real macOS bundle identifier of the app that owns this media session.
    ///
    /// Native Apple Music/Spotify tracks carry their provider bundle; system Now Playing
    /// tracks carry the reporting browser/app bundle when macOS exposes one. `None` means
    /// the source is unknown (e.g. a generic Now Playing session).
    #[serde(default)]
    pub source_bundle_id: Option<String>,
    /// Human-readable source label shown instead of a generic "Now Playing".
    ///
    /// Empty labels resolve to the provider's display name via [`Self::resolved_source_label`].
    #[serde(default)]
    pub source_label: String,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: f64,
    pub position_secs: f64,
    pub position_timestamp_secs: f64,
    /// Whether `position_secs` came from the provider or is an unknown/metadata-only value.
    #[serde(default = "default_true")]
    pub position_known: bool,
    pub playback_state: PlaybackState,
    /// Provider playback rate (`1.0` normal, `0.0`/missing pauses local advance).
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f64,
    /// Shuffle state when the source actually reports one; `None` means unknown/unsupported
    /// (spec #88 US25: never show a made-up value). Legacy payloads without the field decode
    /// as unknown rather than as a fabricated `false`.
    #[serde(default)]
    pub shuffle: Option<bool>,
    /// Repeat mode when the source actually reports one; `None` means unknown/unsupported.
    #[serde(default)]
    pub repeat: Option<RepeatMode>,
    pub artwork_key: Option<String>,
}

/// Serde default for legacy persisted tracks without an explicit rate.
fn default_playback_rate() -> f64 {
    1.0
}

/// Serde default for legacy persisted tracks that always carried a position.
fn default_true() -> bool {
    true
}

impl MediaTrack {
    /// Re-anchors a captured provider snapshot at the local monotonic receipt instant.
    ///
    /// Provider captures (AppleScript query start, adapter line parse) happen before the
    /// snapshot reaches the UI thread. Advancing a playing position by that measured age
    /// and stamping the receipt instant is the only clock anchor Glance uses; the adapter's
    /// own timestamp is never mixed into app time. A measurement age may be arbitrarily
    /// large (browser media republishes positions only on play/seek/pause); the result is
    /// clamped to the track duration instead of to an age window.
    pub fn receipt_at(&mut self, receipt_secs: f64, captured_age_secs: f64) {
        if !receipt_secs.is_finite() {
            return;
        }
        if self.playback_state == PlaybackState::Playing && self.position_known {
            let rate = clamp_playback_rate(self.playback_rate);
            let age = if captured_age_secs.is_finite() {
                captured_age_secs.max(0.0)
            } else {
                0.0
            };
            if self.duration_secs.is_finite() && self.duration_secs > 0.0 {
                self.position_secs =
                    (self.position_secs + age * rate).clamp(0.0, self.duration_secs);
            } else {
                self.position_secs = (self.position_secs + age * rate).max(0.0);
            }
        }
        self.position_timestamp_secs = receipt_secs;
    }

    /// Estimates current playback position at `now_secs` without any polling timer.
    ///
    /// An unknown position has no trustworthy origin, so it never advances from a
    /// fabricated `0:00`; the first real measurement produces the value.
    pub fn estimated_position_at(&self, now_secs: f64) -> f64 {
        if !self.position_known {
            return 0.0;
        }
        estimate_elapsed_secs_at_rate(
            self.position_secs,
            self.position_timestamp_secs,
            self.duration_secs,
            self.playback_state,
            self.playback_rate,
            now_secs,
        )
    }

    /// Returns normalized playback progress in `0.0..=1.0` at `now_secs`.
    pub fn progress_at(&self, now_secs: f64) -> f32 {
        progress_fraction(self.estimated_position_at(now_secs), self.duration_secs)
    }

    /// Whether the source reported a real shuffle state (only then may the UI show it).
    pub const fn shuffle_known(&self) -> bool {
        self.shuffle.is_some()
    }

    /// Whether the source reported a real repeat mode (only then may the UI show it).
    pub const fn repeat_known(&self) -> bool {
        self.repeat.is_some()
    }

    /// Returns the real source bundle identifier, falling back to the provider's known
    /// bundle for native tracks that were constructed without explicit source identity.
    pub fn resolved_bundle_id(&self) -> Option<&str> {
        self.source_bundle_id
            .as_deref()
            .filter(|bundle| !bundle.is_empty())
            .or_else(|| self.provider.bundle_id())
    }

    /// Returns a display-ready source label, falling back to the provider name and then
    /// to the generic "Now Playing" label for unknown system sources.
    pub fn resolved_source_label(&self) -> &str {
        let label = self.source_label.trim();
        if label.is_empty() {
            self.provider.display_name()
        } else {
            label
        }
    }
}

/// Default liveness window before a source that stops reporting becomes [`SourceHealth::Stale`].
pub const DEFAULT_SOURCE_TTL: Duration = Duration::from_secs(60);

/// Liveness of one media source in [`MediaSourceTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceHealth {
    /// The source reported within its TTL and has not run past its known end.
    Healthy,
    /// The source stopped reporting past its TTL.
    Stale,
    /// The playing source ran past its duration + tolerance with no fresh update, or was
    /// cleared.
    Ended,
}

/// A source-owned partial snapshot: `None` means the source did not report that field.
///
/// Merging a partial snapshot never overwrites a known value with an absent field or a
/// fabricated default (unlike a full-snapshot replacement).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaPartialSnapshot {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_secs: Option<f64>,
    pub position_secs: Option<f64>,
    pub position_known: Option<bool>,
    pub playback_state: Option<PlaybackState>,
    pub playback_rate: Option<f64>,
    pub shuffle: Option<bool>,
    pub repeat: Option<RepeatMode>,
    pub source_bundle_id: Option<String>,
    pub source_label: Option<String>,
    pub timestamp_secs: Option<f64>,
}

impl MediaPartialSnapshot {
    /// Merges this partial snapshot into `track`. Absent fields stay untouched.
    fn merge_into(&self, track: &mut MediaTrack, now_secs: f64) {
        if let Some(title) = &self.title {
            track.title.clone_from(title);
        }
        if let Some(artist) = &self.artist {
            track.artist.clone_from(artist);
        }
        if let Some(album) = &self.album {
            track.album.clone_from(album);
        }
        if let Some(duration) = self.duration_secs
            && duration.is_finite()
            && duration > 0.0
        {
            track.duration_secs = duration;
        }
        if let Some(state) = self.playback_state {
            track.playback_state = state;
        }
        if let Some(rate) = self.playback_rate
            && rate.is_finite()
        {
            track.playback_rate = rate;
        }
        if let Some(shuffle) = self.shuffle {
            track.shuffle = Some(shuffle);
        }
        if let Some(repeat) = self.repeat {
            track.repeat = Some(repeat);
        }
        if let Some(bundle) = &self.source_bundle_id {
            track.source_bundle_id = Some(bundle.clone());
        }
        if let Some(label) = &self.source_label {
            track.source_label.clone_from(label);
        }
        let has_new_position = self.position_secs.is_some();
        if let Some(position) = self.position_secs
            && position.is_finite()
        {
            track.position_secs = position;
        }
        match self.position_known {
            Some(known) => track.position_known = known,
            None if has_new_position => track.position_known = true,
            None => {}
        }
        if let Some(timestamp) = self.timestamp_secs
            && timestamp.is_finite()
        {
            track.position_timestamp_secs = timestamp;
        } else if has_new_position && now_secs.is_finite() {
            track.position_timestamp_secs = now_secs;
        }
    }
}

/// One per-provider entry in [`MediaSourceTable`]: its last-known track, liveness and TTL.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSourceEntry {
    pub track: Option<MediaTrack>,
    pub health: SourceHealth,
    pub last_seen_secs: f64,
    pub ttl: Duration,
}

impl MediaSourceEntry {
    pub fn new(ttl: Duration) -> Self {
        Self {
            track: None,
            health: SourceHealth::Healthy,
            last_seen_secs: 0.0,
            ttl,
        }
    }
}

/// Per-`MediaProvider` source table carrying each source's last-known track, health,
/// last-report instant and TTL. Replaces ad-hoc native/system slots.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSourceTable {
    apple_music: MediaSourceEntry,
    spotify: MediaSourceEntry,
    media_remote: MediaSourceEntry,
}

impl Default for MediaSourceTable {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaSourceTable {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_SOURCE_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            apple_music: MediaSourceEntry::new(ttl),
            spotify: MediaSourceEntry::new(ttl),
            media_remote: MediaSourceEntry::new(ttl),
        }
    }

    pub fn entry(&self, provider: MediaProvider) -> &MediaSourceEntry {
        match provider {
            MediaProvider::AppleMusic => &self.apple_music,
            MediaProvider::Spotify => &self.spotify,
            MediaProvider::MediaRemote => &self.media_remote,
        }
    }

    pub fn entry_mut(&mut self, provider: MediaProvider) -> &mut MediaSourceEntry {
        match provider {
            MediaProvider::AppleMusic => &mut self.apple_music,
            MediaProvider::Spotify => &mut self.spotify,
            MediaProvider::MediaRemote => &mut self.media_remote,
        }
    }

    pub fn health(&self, provider: MediaProvider) -> SourceHealth {
        self.entry(provider).health
    }

    pub fn track(&self, provider: MediaProvider) -> Option<&MediaTrack> {
        self.entry(provider).track.as_ref()
    }

    pub fn any_track(&self) -> bool {
        [
            MediaProvider::AppleMusic,
            MediaProvider::Spotify,
            MediaProvider::MediaRemote,
        ]
        .into_iter()
        .any(|provider| self.entry(provider).track.is_some())
    }

    /// Records a fresh track for `provider`: health resets to healthy at `now_secs`.
    pub fn record(&mut self, provider: MediaProvider, track: MediaTrack, now_secs: f64) {
        let entry = self.entry_mut(provider);
        entry.track = Some(track);
        entry.health = SourceHealth::Healthy;
        entry.last_seen_secs = if now_secs.is_finite() {
            now_secs.max(0.0)
        } else {
            0.0
        };
    }

    /// Clears one provider's track and marks it ended, preserving its TTL configuration.
    pub fn clear_provider(&mut self, provider: MediaProvider) {
        let entry = self.entry_mut(provider);
        entry.track = None;
        entry.health = SourceHealth::Ended;
        entry.last_seen_secs = 0.0;
    }

    pub fn clear_all(&mut self) {
        for provider in [
            MediaProvider::AppleMusic,
            MediaProvider::Spotify,
            MediaProvider::MediaRemote,
        ] {
            self.clear_provider(provider);
        }
    }
}

/// Display-ready text for the compact pill and expanded player.
///
/// Browser/app media frequently publishes a title with no artist (Netflix reports the site
/// name, YouTube Music omits it on some sessions). The subtitle therefore falls back to the
/// reporting source ("Google Chrome") instead of rendering a blank second line; the source
/// label itself is always non-empty via [`MediaTrack::resolved_source_label`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaLabels {
    /// Trimmed track title; empty when the provider supplied none.
    pub title: String,
    /// Compact first line: the title, or "Now Playing" for a metadata-free item.
    pub compact_title: String,
    /// Expanded first line: the title, or "Unknown Track".
    pub expanded_title: String,
    /// Second line: the artist when present, otherwise the reporting source.
    pub subtitle: String,
    /// Reporting app/site label ("Google Chrome", "Spotify", "Now Playing").
    pub source_label: String,
    /// Expanded status row: the source while playing, otherwise "Paused".
    pub status: String,
}

impl MediaLabels {
    pub fn from_track(track: &MediaTrack) -> Self {
        let title = track.title.trim().to_string();
        let compact_title = if title.is_empty() {
            "Now Playing".to_string()
        } else {
            title.clone()
        };
        let expanded_title = if title.is_empty() {
            "Unknown Track".to_string()
        } else {
            title.clone()
        };
        let source_label = track.resolved_source_label().to_string();
        let artist = track.artist.trim();
        let subtitle = if artist.is_empty() {
            source_label.clone()
        } else {
            artist.to_string()
        };
        let status = if track.playback_state == PlaybackState::Playing {
            source_label.clone()
        } else {
            "Paused".to_string()
        };
        Self {
            title,
            compact_title,
            expanded_title,
            subtitle,
            source_label,
            status,
        }
    }
}

/// Errors produced by Glance's bounded artwork decode pipeline.
#[derive(Debug)]
pub enum ArtworkError {
    Empty,
    TooLarge,
    InvalidDimensions,
    Decode(String),
}

impl fmt::Display for ArtworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "artwork byte buffer is empty"),
            Self::TooLarge => write!(f, "encoded artwork exceeds the bounded input limit"),
            Self::InvalidDimensions => write!(f, "artwork dimensions or RGBA byte length invalid"),
            Self::Decode(msg) => write!(f, "failed to decode artwork image: {msg}"),
        }
    }
}

impl std::error::Error for ArtworkError {}

/// Bounded straight-alpha RGBA8 album artwork (`<= 180×180 px`, `<= 126 KB`) paired with
/// its `16×16`-extracted [`OklchAccent`] and content fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedArtwork {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub accent: OklchAccent,
    pub fingerprint: u64,
}

/// Decodes PNG/JPEG artwork bytes, strictly downscales to `<= ARTWORK_MAX_DIM` preserving
/// aspect ratio (`<= 126 KB` RGBA8), extracts a readable OKLCH accent from a `16×16`
/// downsample, and drops all intermediate full-resolution buffers before returning.
pub fn decode_and_bound_artwork(encoded: &[u8]) -> Result<DecodedArtwork, ArtworkError> {
    if encoded.is_empty() {
        return Err(ArtworkError::Empty);
    }
    if encoded.len() > ARTWORK_MAX_ENCODED_BYTES {
        return Err(ArtworkError::TooLarge);
    }

    let fingerprint = fnv1a_64(encoded);
    let mut reader = ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .map_err(|err| ArtworkError::Decode(err.to_string()))?;
    // Reject an outsized header before the decoder allocates its full-resolution frame:
    // album covers are downsampled to <=176 px, so a giant source only enables bombs.
    let mut limits = Limits::default();
    limits.max_image_width = Some(ARTWORK_MAX_SOURCE_DIM);
    limits.max_image_height = Some(ARTWORK_MAX_SOURCE_DIM);
    limits.max_alloc = Some(ARTWORK_MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|err| ArtworkError::Decode(err.to_string()))?;

    let bounded = bound_dynamic_image(decoded)?;
    Ok(finalize_bounded_rgba(bounded, fingerprint))
}

/// Bounds a raw straight-alpha RGBA8 buffer to `<= ARTWORK_MAX_DIM` (`<= 126 KB`) and
/// computes its `16×16` OKLCH accent color.
pub fn bound_rgba_and_extract_accent(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<DecodedArtwork, ArtworkError> {
    if width == 0 || height == 0 {
        return Err(ArtworkError::InvalidDimensions);
    }
    if width > ARTWORK_MAX_SOURCE_DIM || height > ARTWORK_MAX_SOURCE_DIM {
        return Err(ArtworkError::TooLarge);
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(ArtworkError::InvalidDimensions)?;
    if rgba.len() != expected_len {
        return Err(ArtworkError::InvalidDimensions);
    }

    let fingerprint = fnv1a_64(rgba);
    let img =
        RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or(ArtworkError::InvalidDimensions)?;
    let bounded = bound_dynamic_image(DynamicImage::ImageRgba8(img))?;
    Ok(finalize_bounded_rgba(bounded, fingerprint))
}

fn bound_dynamic_image(img: DynamicImage) -> Result<RgbaImage, ArtworkError> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(ArtworkError::InvalidDimensions);
    }
    let resized = if w > ARTWORK_MAX_DIM || h > ARTWORK_MAX_DIM {
        img.resize(ARTWORK_MAX_DIM, ARTWORK_MAX_DIM, FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.into_rgba8();
    if rgba.as_raw().len() > ARTWORK_MAX_BYTES {
        return Err(ArtworkError::InvalidDimensions);
    }
    Ok(rgba)
}

fn finalize_bounded_rgba(bounded: RgbaImage, fingerprint: u64) -> DecodedArtwork {
    let sample = DynamicImage::ImageRgba8(bounded.clone()).resize_exact(
        ACCENT_SAMPLE_DIM,
        ACCENT_SAMPLE_DIM,
        FilterType::Triangle,
    );
    let sample_rgba = sample.into_rgba8();
    let accent =
        extract_oklch_accent_rgba(sample_rgba.as_raw(), ACCENT_SAMPLE_DIM, ACCENT_SAMPLE_DIM);
    let (width, height) = bounded.dimensions();
    let mut rgba = bounded.into_raw();
    rgba.shrink_to_fit();

    DecodedArtwork {
        width,
        height,
        rgba,
        accent,
        fingerprint,
    }
}

/// Extracts a vivid, readable [`OklchAccent`] from a small RGBA8 sample (typically `16×16` = 1 KB).
///
/// Uses a 12-sector hue histogram weighted by chroma and mid-lightness so a vibrant subject
/// beats a dark background without hue-cancellation, then enforces a dark-surface readability
/// floor (`l >= 0.58`) so near-black covers never vanish against the `#000000` notch shell.
pub fn extract_oklch_accent_rgba(rgba: &[u8], width: u32, height: u32) -> OklchAccent {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || rgba.len() < expected {
        return OklchAccent::DEFAULT_NEUTRAL;
    }

    const BINS: usize = 12;
    let mut bin_weights = [0.0f32; BINS];
    let mut bin_l = [0.0f32; BINS];
    let mut bin_a = [0.0f32; BINS];
    let mut bin_b = [0.0f32; BINS];

    let mut fallback_weight = 0.0f32;
    let mut fallback_l = 0.0f32;

    let (pixels, _) = rgba[..expected].as_chunks::<4>();
    for px in pixels {
        if px[3] < 128 {
            continue;
        }
        let (l, a, b) = srgb_u8_to_oklab(px[0], px[1], px[2]);
        let c = (a * a + b * b).sqrt();

        fallback_weight += 1.0;
        fallback_l += l;

        if c < 0.045 {
            continue;
        }

        let hue_deg = b.atan2(a).to_degrees().rem_euclid(360.0);
        let bin = ((hue_deg / 30.0).floor() as usize) % BINS;
        // Prefer vivid mid-tones over near-black shadows or blown-out whites.
        let lightness_pref = (1.0 - (l - 0.58).abs() * 1.4).clamp(0.15, 1.0);
        let weight = c * c.sqrt() * lightness_pref;

        bin_weights[bin] += weight;
        bin_l[bin] += l * weight;
        bin_a[bin] += a * weight;
        bin_b[bin] += b * weight;
    }

    let mut best_bin = 0usize;
    let mut best_weight = 0.0f32;
    for (idx, &w) in bin_weights.iter().enumerate() {
        if w > best_weight {
            best_weight = w;
            best_bin = idx;
        }
    }

    if best_weight <= 1e-4 {
        let avg_l = if fallback_weight > 0.0 {
            fallback_l / fallback_weight
        } else {
            0.5
        };
        return OklchAccent::new(avg_l.clamp(0.60, 0.78), 0.02, 245.0);
    }

    // Smooth across the winning hue sector and its two immediate neighbors (±30°) so hues
    // sitting on a 30° bin boundary blend without quantization jitter.
    let prev_bin = (best_bin + BINS - 1) % BINS;
    let next_bin = (best_bin + 1) % BINS;
    let total_w = bin_weights[prev_bin] + bin_weights[best_bin] + bin_weights[next_bin];
    let avg_l = (bin_l[prev_bin] + bin_l[best_bin] + bin_l[next_bin]) / total_w;
    let avg_a = (bin_a[prev_bin] + bin_a[best_bin] + bin_a[next_bin]) / total_w;
    let avg_b = (bin_b[prev_bin] + bin_b[best_bin] + bin_b[next_bin]) / total_w;

    let raw_c = (avg_a * avg_a + avg_b * avg_b).sqrt();
    let hue_deg = avg_b.atan2(avg_a).to_degrees().rem_euclid(360.0);

    OklchAccent::new(avg_l.clamp(0.60, 0.78), raw_c.clamp(0.12, 0.22), hue_deg)
}

fn srgb_u8_to_linear(channel: u8) -> f32 {
    let s = f32::from(channel) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_u8_to_oklab(r_u8: u8, g_u8: u8, b_u8: u8) -> (f32, f32, f32) {
    let r = srgb_u8_to_linear(r_u8);
    let g = srgb_u8_to_linear(g_u8);
    let b = srgb_u8_to_linear(b_u8);

    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();

    let ok_l = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let ok_a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let ok_b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    (ok_l, ok_a, ok_b)
}

/// Pure elapsed-time estimation from an observed anchor position and timestamp.
///
/// Advances linearly only while [`PlaybackState::Playing`], freezes while `Paused`,
/// resets to `0.0` while `Stopped`, ignores negative clock jitter, and clamps cleanly
/// to `0.0..=duration_secs`.
pub fn estimate_elapsed_secs(
    position_secs: f64,
    timestamp_secs: f64,
    duration_secs: f64,
    state: PlaybackState,
    now_secs: f64,
) -> f64 {
    estimate_elapsed_secs_at_rate(
        position_secs,
        timestamp_secs,
        duration_secs,
        state,
        1.0,
        now_secs,
    )
}

/// Rate-aware elapsed estimation used for podcasts and other non-1× playback.
pub fn estimate_elapsed_secs_at_rate(
    position_secs: f64,
    timestamp_secs: f64,
    duration_secs: f64,
    state: PlaybackState,
    rate: f64,
    now_secs: f64,
) -> f64 {
    if !position_secs.is_finite() {
        return 0.0;
    }
    let base = position_secs.max(0.0);
    let duration = if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        0.0
    };

    let raw = match state {
        PlaybackState::Stopped => 0.0,
        PlaybackState::Paused => base,
        PlaybackState::Playing => {
            let delta = if now_secs.is_finite() && timestamp_secs.is_finite() {
                (now_secs - timestamp_secs).max(0.0)
            } else {
                0.0
            };
            let rate = clamp_playback_rate(rate);
            base + delta * rate
        }
    };

    if duration > 0.0 {
        raw.clamp(0.0, duration)
    } else {
        raw.max(0.0)
    }
}

/// Computes normalized playback progress in `0.0..=1.0`, returning `0.0` for zero or invalid durations.
pub fn progress_fraction(elapsed_secs: f64, duration_secs: f64) -> f32 {
    if !elapsed_secs.is_finite() || !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    (elapsed_secs / duration_secs).clamp(0.0, 1.0) as f32
}

/// Formats a media timestamp in seconds as `"m:ss"` (or `"h:mm:ss"` for tracks >= 1 hour).
pub fn format_media_time(secs: f64) -> String {
    let mut text = String::new();
    format_media_time_into(&mut text, secs);
    text
}

/// Formats into an existing buffer so the 1 Hz native label tick never allocates.
pub fn format_media_time_into(text: &mut String, secs: f64) {
    use std::fmt::Write as _;

    text.clear();
    if !secs.is_finite() || secs <= 0.0 {
        text.push_str("0:00");
        return;
    }
    let total = secs.floor() as u64;
    let hours = total / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        write!(text, "{hours}:{minutes:02}:{seconds:02}").ok();
    } else {
        write!(text, "{minutes}:{seconds:02}").ok();
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    if hash == 0 { 1 } else { hash }
}

/// A provider measurement age waiting to be applied on the next clock reconcile.
///
/// It is consumed once, then the stored track holds the clock's receipt-anchored position so
/// later re-arbitration cannot re-apply the same measurement age.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingMeasurement {
    provider: MediaProvider,
    measured_age_secs: f64,
    receipt_latency_secs: f64,
}

/// Pause-idle-grace deadline change requested by a media transition.
///
/// `MediaState` no longer stores a pending timer or protocol token; the core notch machine
/// owns the single `MediaPauseIdleGrace` deadline slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PauseGraceAction {
    /// Leave the existing deadline slot untouched.
    Keep,
    /// Ensure the deadline is armed; an already-armed deadline is not extended.
    ArmIfUnarmed,
    /// Cancel any pending pause-idle-grace deadline.
    Cancel,
}

/// Result of a media transition: desired live-activity state, emitted commands, and the
/// core-owned pause-idle-grace deadline action.
#[derive(Debug)]
pub(crate) struct MediaTransition {
    pub(crate) active: bool,
    pub(crate) effects: Effects<PlatformCommand>,
    pub(crate) pause_grace: PauseGraceAction,
}

/// Event-driven state machine managing active media metadata, OKLCH ambient tint,
/// pause-idle-grace dormancy state, transport dispatch, source arbitration, and
/// opt-in MediaRemote mode.
#[derive(Clone, Debug)]
pub struct MediaState {
    track: Option<MediaTrack>,
    sources: MediaSourceTable,
    pending_measurement: Option<PendingMeasurement>,
    accent: OklchAccent,
    artwork: ArtworkStore,
    fallback: Option<FallbackCover>,
    clock: PlaybackClock,
    pause_idle_grace: Duration,
    universal_media_remote: bool,
    helper_info: MediaHelperInfo,
    revision: u64,
}

impl Default for MediaState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl MediaState {
    pub fn new(universal_media_remote: bool) -> Self {
        let helper_info = if universal_media_remote {
            MediaHelperInfo::idle()
        } else {
            MediaHelperInfo::disabled()
        };
        Self {
            track: None,
            sources: MediaSourceTable::new(),
            pending_measurement: None,
            accent: OklchAccent::DEFAULT_NEUTRAL,
            artwork: ArtworkStore::new(),
            fallback: None,
            clock: PlaybackClock::new(),
            pause_idle_grace: DEFAULT_PAUSE_IDLE_GRACE,
            universal_media_remote,
            helper_info,
            revision: 0,
        }
    }

    pub fn track(&self) -> Option<&MediaTrack> {
        self.track.as_ref()
    }

    /// Whether a native source (Apple Music or Spotify) is playing and healthy.
    ///
    /// While this is true the system helper probe is suppressed (#134): native playback
    /// already reports through the native provider and never needs a browser helper.
    pub fn has_live_native_source(&self) -> bool {
        [MediaProvider::AppleMusic, MediaProvider::Spotify]
            .into_iter()
            .any(|provider| {
                self.sources.health(provider) == SourceHealth::Healthy
                    && self
                        .sources
                        .track(provider)
                        .is_some_and(|track| track.playback_state == PlaybackState::Playing)
            })
    }

    /// Per-provider source table carrying liveness, last-seen and TTL.
    pub fn sources(&self) -> &MediaSourceTable {
        &self.sources
    }

    /// Alias for [`Self::sources`].
    pub fn source_table(&self) -> &MediaSourceTable {
        &self.sources
    }

    pub fn source_health(&self, provider: MediaProvider) -> SourceHealth {
        self.sources.health(provider)
    }

    pub fn source_track(&self, provider: MediaProvider) -> Option<&MediaTrack> {
        self.sources.track(provider)
    }

    /// Configures how long `provider` may stay silent before [`Self::evaluate_staleness`]
    /// demotes a playing source.
    pub fn set_source_ttl(&mut self, provider: MediaProvider, ttl: Duration) {
        self.sources.entry_mut(provider).ttl = ttl;
    }

    pub const fn accent(&self) -> OklchAccent {
        self.accent
    }

    /// The retained current cover, if any. Survives pause/play, helper restart and Deep Dormant.
    pub fn artwork(&self) -> Option<&DecodedArtwork> {
        self.artwork.current()
    }

    pub fn has_artwork(&self) -> bool {
        self.artwork.has_current()
    }

    pub fn artwork_fingerprint(&self) -> Option<u64> {
        self.artwork.current().map(|art| art.fingerprint)
    }

    /// Deterministic generated cover used when the source provides no artwork.
    pub fn fallback_cover(&self) -> Option<&FallbackCover> {
        self.fallback.as_ref()
    }

    /// The single monotonic playback clock shared by every elapsed/progress read.
    pub const fn clock(&self) -> &PlaybackClock {
        &self.clock
    }

    pub fn playback_position_at(&self, now_secs: f64) -> f64 {
        self.clock.elapsed_at(now_secs)
    }

    pub fn playback_progress_at(&self, now_secs: f64) -> f32 {
        self.clock.progress_at(now_secs)
    }

    pub fn is_playing(&self) -> bool {
        self.track
            .as_ref()
            .is_some_and(|t| t.playback_state == PlaybackState::Playing)
    }

    pub fn is_paused(&self) -> bool {
        self.track
            .as_ref()
            .is_some_and(|t| t.playback_state == PlaybackState::Paused)
    }

    pub const fn universal_media_remote(&self) -> bool {
        self.universal_media_remote
    }

    pub const fn helper_info(&self) -> &MediaHelperInfo {
        &self.helper_info
    }

    /// Updates helper diagnostics (status + last measured RSS) without bumping the media
    /// view revision: helper memory telemetry never triggers a Rune redraw or present.
    pub fn set_helper_info(&mut self, info: MediaHelperInfo) -> bool {
        if self.helper_info == info {
            return false;
        }
        self.helper_info = info;
        true
    }

    /// Alias for [`Self::set_helper_info`] for callers naming the telemetry update path.
    pub fn on_helper_info_updated(&mut self, info: MediaHelperInfo) -> bool {
        self.set_helper_info(info)
    }

    pub(crate) fn on_helper_status(&mut self, info: MediaHelperInfo) -> bool {
        self.set_helper_info(info)
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn pause_idle_grace(&self) -> Duration {
        self.pause_idle_grace
    }

    pub fn set_pause_idle_grace(&mut self, grace: Duration) {
        self.pause_idle_grace = grace;
    }

    /// Directly configures media state for deterministic headless `--scene` snapshots.
    pub fn set_for_scene(
        &mut self,
        track: Option<MediaTrack>,
        artwork: Option<DecodedArtwork>,
        now_secs: f64,
    ) {
        self.sources.clear_all();
        self.pending_measurement = None;
        self.track = None;
        self.artwork.clear_source();
        self.clock.clear();
        self.accent = OklchAccent::DEFAULT_NEUTRAL;
        self.fallback = None;
        if let Some(track) = track {
            let identity = MediaIdentity::from_track(&track);
            self.sources.record(track.provider, track.clone(), now_secs);
            self.artwork.sync_identity(Some(identity.clone()));
            if let Some(artwork) = artwork {
                let key = ArtworkKey::from_fingerprint(artwork.fingerprint);
                let _ = self.artwork.store(&identity, key, artwork);
            }
            let content = PlaybackContent::from_track(&track);
            self.clock.observe(
                PlaybackObservation {
                    content,
                    position_secs: track.position_known.then_some(track.position_secs),
                    duration_secs: track.duration_secs,
                    playback_state: track.playback_state,
                    rate: track.playback_rate,
                    age: PlaybackObservationAge::Receipt,
                },
                now_secs,
            );
            self.track = Some(track);
            self.refresh_accent();
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// Applies an incoming playback metadata/state update.
    ///
    /// Native Apple Music/Spotify and system Now Playing reports are stored independently and
    /// arbitrated: a playing native source beats a paused system source, a playing system
    /// source beats a paused native source, and a Music/Spotify report on the system path is
    /// deduplicated while the matching native provider has a session.
    pub(crate) fn on_playback_updated(
        &mut self,
        next: MediaTrack,
        currently_active: bool,
    ) -> MediaTransition {
        let provider = next.provider;
        let suppressed = provider == MediaProvider::MediaRemote && self.system_suppressed(&next);
        let now_secs = if next.position_timestamp_secs.is_finite() {
            next.position_timestamp_secs.max(0.0)
        } else {
            0.0
        };
        // A receipt-aged update supersedes any unconsumed measurement for the same provider.
        if self
            .pending_measurement
            .is_some_and(|pending| pending.provider == provider)
        {
            self.pending_measurement = None;
        }
        // Keep even a deduplicated system report in the source table: it is only
        // suppressed while the matching native source is healthy, never forever.
        self.sources.record(provider, next, now_secs);
        if suppressed {
            return MediaTransition {
                active: currently_active,
                effects: Effects::none(),
                pause_grace: PauseGraceAction::Keep,
            };
        }
        self.reconcile_selection(currently_active)
    }

    /// Applies a system Now Playing snapshot that carries the adapter's measurement age.
    ///
    /// The position is stored un-advanced. The clock applies the measurement age with the
    /// playing-time rule (see [`PlaybackClock::observe_captured`]) and the authority rule,
    /// then the stored track is rewritten to the clock's receipt-anchored position.
    pub(crate) fn on_playback_observed(
        &mut self,
        next: MediaTrack,
        measured_age_secs: f64,
        receipt_latency_secs: f64,
        currently_active: bool,
    ) -> MediaTransition {
        let provider = next.provider;
        let suppressed = provider == MediaProvider::MediaRemote && self.system_suppressed(&next);
        let now_secs = if next.position_timestamp_secs.is_finite() {
            next.position_timestamp_secs.max(0.0)
        } else {
            0.0
        };
        if suppressed {
            self.sources.record(provider, next, now_secs);
            return MediaTransition {
                active: currently_active,
                effects: Effects::none(),
                pause_grace: PauseGraceAction::Keep,
            };
        }

        self.pending_measurement = Some(PendingMeasurement {
            provider,
            // NaN/negative ages fall back to zero; an infinite age is rejected by the clock
            // and replaced with this capture's receipt latency.
            measured_age_secs: measured_age_secs.max(0.0),
            receipt_latency_secs: if receipt_latency_secs.is_finite() {
                receipt_latency_secs.max(0.0)
            } else {
                0.0
            },
        });
        self.sources.record(provider, next, now_secs);
        self.reconcile_selection(currently_active)
    }

    /// Clears one provider's source slot (e.g. Spotify quit) while leaving other sources intact.
    pub(crate) fn on_source_cleared(
        &mut self,
        provider: MediaProvider,
        currently_active: bool,
    ) -> MediaTransition {
        if self
            .pending_measurement
            .is_some_and(|pending| pending.provider == provider)
        {
            self.pending_measurement = None;
        }
        let removed = self.sources.entry_mut(provider).track.take().is_some();
        self.sources.entry_mut(provider).health = SourceHealth::Ended;
        if !removed {
            return MediaTransition {
                active: currently_active,
                effects: Effects::none(),
                pause_grace: PauseGraceAction::Keep,
            };
        }
        self.reconcile_selection(currently_active)
    }

    /// Applies a source-owned partial snapshot for `provider` at receipt instant `now_secs`.
    ///
    /// Absent (`None`) fields preserve the last known value instead of overwriting it with
    /// `None` or a fabricated default; the source entry becomes [`SourceHealth::Healthy`]
    /// with `last_seen_secs == now_secs`. Returns whether the visible state changed.
    pub fn apply_partial_snapshot(
        &mut self,
        provider: MediaProvider,
        partial: MediaPartialSnapshot,
        now_secs: f64,
    ) -> bool {
        let now = if now_secs.is_finite() {
            now_secs.max(0.0)
        } else {
            0.0
        };
        if self
            .pending_measurement
            .is_some_and(|pending| pending.provider == provider)
        {
            self.pending_measurement = None;
        }

        let mut track = match self.sources.entry(provider).track.clone() {
            Some(track) => track,
            None => MediaTrack {
                provider,
                source_bundle_id: None,
                source_label: String::new(),
                track_id: String::new(),
                title: String::new(),
                artist: String::new(),
                album: String::new(),
                duration_secs: 0.0,
                position_secs: 0.0,
                position_timestamp_secs: now,
                position_known: false,
                playback_state: PlaybackState::Stopped,
                playback_rate: 1.0,
                shuffle: None,
                repeat: None,
                artwork_key: None,
            },
        };
        track.provider = provider;
        partial.merge_into(&mut track, now);
        let suppressed = provider == MediaProvider::MediaRemote && self.system_suppressed(&track);
        self.sources.record(provider, track, now);
        if suppressed {
            return false;
        }

        let before = self.revision;
        let currently_active = self.is_playing();
        self.reconcile_selection(currently_active);
        self.revision != before
    }

    /// Evaluates per-source staleness at local instant `now_secs`.
    ///
    /// A playing source that stops reporting past its TTL becomes [`SourceHealth::Stale`];
    /// one that runs past its known duration plus [`CONTENT_DURATION_TOLERANCE`] with no fresh
    /// update becomes [`SourceHealth::Ended`]. Non-healthy sources are demoted out of playing
    /// and are never selected, so a silent source cannot leave the pill at 100% and a stale
    /// native entry cannot suppress a playing system source indefinitely.
    pub fn evaluate_staleness(&mut self, now_secs: f64) -> bool {
        if !now_secs.is_finite() {
            return false;
        }
        let now = now_secs.max(0.0);
        let mut any_changed = false;
        for provider in [
            MediaProvider::AppleMusic,
            MediaProvider::Spotify,
            MediaProvider::MediaRemote,
        ] {
            let next_health = {
                let entry = self.sources.entry(provider);
                let Some(track) = entry.track.as_ref() else {
                    continue;
                };
                let age = (now - entry.last_seen_secs).max(0.0);
                let past_ttl = age > entry.ttl.as_secs_f64();
                let past_end = track.playback_state == PlaybackState::Playing
                    && Self::track_past_end(track, entry.last_seen_secs, now);
                if past_end {
                    SourceHealth::Ended
                } else if past_ttl {
                    if track.playback_state == PlaybackState::Stopped {
                        SourceHealth::Ended
                    } else {
                        SourceHealth::Stale
                    }
                } else {
                    entry.health
                }
            };
            let entry = self.sources.entry_mut(provider);
            let mut changed = false;
            if next_health != entry.health {
                entry.health = next_health;
                changed = true;
            }
            if entry.health != SourceHealth::Healthy
                && entry
                    .track
                    .as_ref()
                    .is_some_and(|track| track.playback_state == PlaybackState::Playing)
            {
                if let Some(track) = entry.track.as_mut() {
                    if track.position_known {
                        let elapsed = track.estimated_position_at(now);
                        track.position_secs = elapsed;
                        track.position_timestamp_secs = now;
                    }
                    track.playback_state = PlaybackState::Paused;
                }
                changed = true;
            }
            if changed {
                any_changed = true;
            }
        }
        if !any_changed {
            return false;
        }
        if self
            .pending_measurement
            .is_some_and(|pending| self.sources.health(pending.provider) != SourceHealth::Healthy)
        {
            self.pending_measurement = None;
        }
        let currently_active = self.is_playing();
        self.reconcile_selection(currently_active);
        true
    }

    fn track_past_end(track: &MediaTrack, last_seen_secs: f64, now_secs: f64) -> bool {
        if !track.position_known || !(track.duration_secs.is_finite() && track.duration_secs > 0.0)
        {
            return false;
        }
        let rate = clamp_playback_rate(track.playback_rate);
        let base = if track.position_secs.is_finite() {
            track.position_secs.max(0.0)
        } else {
            0.0
        };
        let anchor = if track.position_timestamp_secs.is_finite() {
            track.position_timestamp_secs
        } else {
            last_seen_secs
        };
        let position_at_last_seen = if last_seen_secs > anchor {
            base + (last_seen_secs - anchor) * rate
        } else {
            base
        };
        let remaining = (track.duration_secs - position_at_last_seen).max(0.0);
        let wall_to_end = remaining / rate;
        let tolerance = CONTENT_DURATION_TOLERANCE.as_secs_f64();
        now_secs > last_seen_secs + wall_to_end + tolerance
    }

    /// Clears the active media session (player exited or stopped) and requests pause-grace cancellation.
    pub(crate) fn on_playback_cleared(&mut self) -> PauseGraceAction {
        let had_data =
            self.track.is_some() || self.artwork.has_current() || self.sources.any_track();
        self.track = None;
        self.sources.clear_all();
        self.pending_measurement = None;
        self.clock.clear();
        self.artwork.clear_source();
        self.accent = OklchAccent::DEFAULT_NEUTRAL;
        self.fallback = None;
        if had_data {
            self.revision = self.revision.wrapping_add(1);
        }
        PauseGraceAction::Cancel
    }

    fn system_suppressed(&self, next: &MediaTrack) -> bool {
        let Some(bundle) = next.resolved_bundle_id() else {
            return false;
        };
        [MediaProvider::AppleMusic, MediaProvider::Spotify]
            .into_iter()
            .any(|provider| {
                let entry = self.sources.entry(provider);
                entry.health == SourceHealth::Healthy
                    && entry
                        .track
                        .as_ref()
                        .and_then(|native| native.resolved_bundle_id())
                        .is_some_and(|native| native.eq_ignore_ascii_case(bundle))
            })
    }

    /// Arbitration order: playing native > playing system > paused native > paused system.
    /// Stopped, absent and non-healthy sources are never selected; a system source matching a
    /// healthy native bundle is suppressed only while that native source stays healthy.
    fn select_source(&self) -> Option<&MediaTrack> {
        let native_entry = |provider: MediaProvider| {
            let entry = self.sources.entry(provider);
            (entry.health == SourceHealth::Healthy)
                .then_some(entry.track.as_ref())
                .flatten()
                .filter(|track| track.playback_state != PlaybackState::Stopped)
        };
        let native = [
            native_entry(MediaProvider::AppleMusic),
            native_entry(MediaProvider::Spotify),
        ];
        let system_entry = self.sources.entry(MediaProvider::MediaRemote);
        let system = (system_entry.health == SourceHealth::Healthy)
            .then_some(system_entry.track.as_ref())
            .flatten()
            .filter(|track| track.playback_state != PlaybackState::Stopped)
            .filter(|track| !self.system_suppressed(track));

        let native_playing = native
            .iter()
            .flatten()
            .copied()
            .find(|track| track.playback_state == PlaybackState::Playing);
        let native_any = native.iter().flatten().copied().next();
        native_playing
            .or_else(|| system.filter(|track| track.playback_state == PlaybackState::Playing))
            .or(native_any)
            .or(system)
    }

    fn reconcile_selection(&mut self, currently_active: bool) -> MediaTransition {
        let previous = self.track.take();
        let selected = self.select_source().cloned();
        let previous_identity = previous.as_ref().map(MediaIdentity::from_track);
        let next_identity = selected.as_ref().map(MediaIdentity::from_track);
        let identity_changed = previous_identity != next_identity;
        // Position/timestamp-only snapshots keep the same visible track. The native clock
        // reads the position directly, so they must not force a Rune repaint.
        let visible_changed = match (previous.as_ref(), selected.as_ref()) {
            (Some(previous), Some(selected)) => !Self::same_visible_track(previous, selected),
            (None, None) => false,
            _ => true,
        };

        let mut accent_changed = identity_changed;
        if selected.is_none() && previous.is_some() {
            // No source is selected any more: this is a real source clear, not a paused
            // track waiting to resume.
            self.artwork.clear_source();
        } else if identity_changed {
            // A real track change may release the visible cover; the same-identity path
            // is a metadata-only update and never clears it.
            accent_changed |= self.artwork.sync_identity(next_identity.clone());
        }

        if visible_changed {
            self.revision = self.revision.wrapping_add(1);
        }
        self.track = selected;

        // A provider measurement age is consumed exactly once, and only when the source that
        // reported it owns the clock now.
        let pending_measurement = self.pending_measurement.filter(|pending| {
            self.track
                .as_ref()
                .is_some_and(|track| track.provider == pending.provider)
        });

        match self.track.as_ref() {
            Some(track) => {
                // The clock is keyed by content, not by provider/source. A failed or
                // metadata-only position stays unknown instead of looking like 0:00.
                let content = PlaybackContent::from_track(track);
                let same_content = self.clock.matches_content(&content);
                let duration_secs = if track.duration_secs > 0.0 {
                    track.duration_secs
                } else if same_content {
                    self.clock.duration_secs()
                } else {
                    0.0
                };
                let (age, captured_age_secs) = match pending_measurement {
                    Some(pending) => (
                        PlaybackObservationAge::Measured(pending.measured_age_secs),
                        pending.receipt_latency_secs,
                    ),
                    None => (PlaybackObservationAge::Receipt, 0.0),
                };
                self.clock.observe_captured(
                    PlaybackObservation {
                        content,
                        position_secs: track.position_known.then_some(track.position_secs),
                        duration_secs,
                        playback_state: track.playback_state,
                        rate: track.playback_rate,
                        age,
                    },
                    captured_age_secs,
                    track.position_timestamp_secs,
                );
            }
            None => {
                self.clock.clear();
                self.pending_measurement = None;
            }
        }
        if pending_measurement.is_some() {
            self.pending_measurement = None;
            // Store the clock's receipt-anchored position, not the raw measurement, so any
            // later re-arbitration observes an idempotent receipt-aged sample.
            if let Some(track) = self.track.as_mut() {
                track.position_secs = self.clock.elapsed_at(track.position_timestamp_secs);
                track.position_known = self.clock.position_known();
            }
            self.mirror_selected_track();
        }
        if accent_changed || self.track.is_none() {
            self.refresh_accent();
        }

        let state = self.track.as_ref().map(|track| track.playback_state);
        let (active, pause_grace) = match state {
            Some(PlaybackState::Playing) => (true, PauseGraceAction::Cancel),
            Some(PlaybackState::Paused) => {
                if self.pause_idle_grace.is_zero() {
                    (false, PauseGraceAction::Cancel)
                } else if currently_active {
                    (true, PauseGraceAction::ArmIfUnarmed)
                } else {
                    (false, PauseGraceAction::Keep)
                }
            }
            Some(PlaybackState::Stopped) | None => (false, PauseGraceAction::Cancel),
        };
        MediaTransition {
            active,
            effects: Effects::none(),
            pause_grace,
        }
    }

    /// Compares the fields that can change the rendered media card. Position and receipt
    /// timestamp are deliberately excluded: helpers resend them on a cadence while the track
    /// is unchanged, and the native elapsed clock already owns those updates.
    fn same_visible_track(a: &MediaTrack, b: &MediaTrack) -> bool {
        a.provider == b.provider
            && a.source_bundle_id == b.source_bundle_id
            && a.source_label == b.source_label
            && a.title == b.title
            && a.artist == b.artist
            && a.album == b.album
            && a.duration_secs == b.duration_secs
            && a.position_known == b.position_known
            && a.playback_state == b.playback_state
            && a.playback_rate == b.playback_rate
            && a.shuffle == b.shuffle
            && a.repeat == b.repeat
    }

    fn mirror_selected_track(&mut self) {
        let Some(track) = self.track.clone() else {
            return;
        };
        let entry = self.sources.entry_mut(track.provider);
        if entry
            .track
            .as_ref()
            .is_some_and(|existing| existing.provider == track.provider)
        {
            entry.track = Some(track);
        }
    }
    pub(crate) fn set_universal_media_remote(
        &mut self,
        enabled: bool,
        currently_active: bool,
    ) -> MediaTransition {
        if self.universal_media_remote == enabled {
            return MediaTransition {
                active: currently_active,
                effects: Effects::none(),
                pause_grace: PauseGraceAction::Keep,
            };
        }
        self.universal_media_remote = enabled;
        self.helper_info = if enabled {
            MediaHelperInfo::idle()
        } else {
            MediaHelperInfo::disabled()
        };
        self.revision = self.revision.wrapping_add(1);
        let mut effects = Effects::one(PlatformCommand::SetUniversalMediaRemote { enabled });
        if enabled {
            return MediaTransition {
                active: currently_active,
                effects,
                pause_grace: PauseGraceAction::Keep,
            };
        }

        // Disabling Browser & System Media is a real source removal: do not keep a
        // selected MediaRemote track/clock/cover that no helper will ever clear.
        self.pending_measurement = None;
        let had_system_entry = self
            .sources
            .entry(MediaProvider::MediaRemote)
            .track
            .is_some();
        self.sources.clear_provider(MediaProvider::MediaRemote);
        let had_system = had_system_entry
            || self
                .track
                .as_ref()
                .is_some_and(|track| track.provider == MediaProvider::MediaRemote);
        if !had_system {
            return MediaTransition {
                active: currently_active,
                effects,
                pause_grace: PauseGraceAction::Keep,
            };
        }
        let reconciliation = self.reconcile_selection(currently_active);
        effects.extend(reconciliation.effects);
        MediaTransition {
            active: reconciliation.active,
            effects,
            pause_grace: reconciliation.pause_grace,
        }
    }

    /// Stores an off-thread decoded cover for the track it was decoded for.
    ///
    /// `owner` is captured together with the decode request, never inferred at arrival. A
    /// cover whose track is no longer selected never touches the visible cover: it is kept
    /// warm under its own identity in the bounded recent cache so a quick skip back shows it
    /// without waiting for the producer to resend, and the delivery itself does not rebuild
    /// the notch (no revision bump, no present, no wake).
    ///
    /// Metadata-only snapshots are handled by identity reconciliation and never reach here,
    /// so they cannot erase a retained cover.
    pub(crate) fn on_artwork_decoded(
        &mut self,
        owner: &MediaIdentity,
        decoded: DecodedArtwork,
    ) -> bool {
        let key = ArtworkKey::from_fingerprint(decoded.fingerprint);
        let current_owner = self.track.as_ref().map(MediaIdentity::from_track);
        if current_owner.as_ref() != Some(owner) {
            // The selected track changed while this cover was decoding. Cache it by owner;
            // `reconcile_selection` restores it if that track comes back.
            let _ = self.artwork.cache_for_owner(owner, key, decoded);
            return false;
        }
        if !self.artwork.store(owner, key, decoded) {
            return false;
        }
        self.refresh_accent();
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Deep Dormant keeps the current cover (and its 126 KB) but releases the recent cache.
    pub(crate) fn on_deep_dormant(&mut self) {
        let _ = self.artwork.trim_for_dormant();
    }

    fn refresh_accent(&mut self) {
        self.fallback = self.track.as_ref().map(generated_fallback_cover);
        self.accent = self
            .artwork
            .current()
            .map(|art| art.accent)
            .or_else(|| self.fallback.as_ref().map(|fallback| fallback.accent))
            .unwrap_or(OklchAccent::DEFAULT_NEUTRAL);
    }

    /// Handles a user transport action, returning `(Option<desired_media_active>, effects)`.
    pub(crate) fn on_transport(
        &mut self,
        command: MediaCommand,
        now_secs: f64,
        currently_active: bool,
    ) -> (Option<bool>, Effects<PlatformCommand>, PauseGraceAction) {
        let Some(track) = self.track.as_mut() else {
            return (None, Effects::none(), PauseGraceAction::Keep);
        };
        let provider = track.provider;
        let mut outbound = command;

        // Unknown shuffle/repeat is never shown as a live control, so a stray transport
        // event for it must not dispatch a dead command or fabricate a state.
        match command {
            MediaCommand::ToggleShuffle if track.shuffle.is_none() => {
                return (None, Effects::none(), PauseGraceAction::Keep);
            }
            MediaCommand::CycleRepeat if track.repeat.is_none() => {
                return (None, Effects::none(), PauseGraceAction::Keep);
            }
            _ => {}
        }

        match command {
            MediaCommand::PlayPause => {
                track.position_secs = self.clock.elapsed_at(now_secs);
                track.position_timestamp_secs = now_secs;
                if track.playback_state == PlaybackState::Playing {
                    self.clock.pause(now_secs);
                    track.playback_state = PlaybackState::Paused;
                    track.playback_rate = 0.0;
                } else {
                    track.playback_state = PlaybackState::Playing;
                    track.playback_rate = 1.0;
                    self.clock.play(now_secs);
                }
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::Play => {
                track.position_secs = self.clock.elapsed_at(now_secs);
                track.position_timestamp_secs = now_secs;
                track.playback_state = PlaybackState::Playing;
                track.playback_rate = 1.0;
                self.clock.play(now_secs);
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::Pause => {
                track.position_secs = self.clock.elapsed_at(now_secs);
                track.position_timestamp_secs = now_secs;
                track.playback_state = PlaybackState::Paused;
                track.playback_rate = 0.0;
                self.clock.pause(now_secs);
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::Seek { position_secs } => {
                let clamped = if position_secs.is_finite() {
                    if track.duration_secs > 0.0 {
                        position_secs.clamp(0.0, track.duration_secs)
                    } else {
                        position_secs.max(0.0)
                    }
                } else {
                    0.0
                };
                track.position_secs = clamped;
                track.position_timestamp_secs = now_secs;
                self.clock.seek(clamped, now_secs);
                self.revision = self.revision.wrapping_add(1);
                outbound = MediaCommand::Seek {
                    position_secs: clamped,
                };
            }
            MediaCommand::ToggleShuffle => {
                if let Some(shuffle) = track.shuffle {
                    track.shuffle = Some(!shuffle);
                }
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::CycleRepeat => {
                if let Some(repeat) = track.repeat {
                    track.repeat = Some(repeat.next());
                }
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::NextTrack | MediaCommand::PreviousTrack => {}
        }

        // Keep the source slot in sync with optimistic UI state, then re-arbitrate so a
        // paused native player hands the notch over to a still-playing system source.
        self.mirror_selected_track();
        let MediaTransition {
            active: desired_active,
            mut effects,
            pause_grace,
        } = self.reconcile_selection(currently_active);
        effects.push(PlatformCommand::SendMediaCommand {
            provider,
            command: outbound,
        });
        let transition = (desired_active != currently_active).then_some(desired_active);
        (transition, effects, pause_grace)
    }

    /// Handles a core-owned `MediaPauseIdleGrace` deadline firing.
    /// Returns `true` when grace legitimately expired and media live activity should go dormant.
    pub(crate) fn on_pause_grace_fired(&mut self) -> bool {
        !self.is_playing()
    }
}
