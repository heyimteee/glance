//! Pure domain models, elapsed-time math, bounded `<= 180×180 px` (`<= 126 KB`) artwork
//! decoding, and `16×16` OKLCH accent color extraction for Glance's Music live activity.
//!
//! Zero OS, FFI, GPU, or CoreImage dependencies (`#![forbid(unsafe_code)]`).

use std::fmt;
use std::io::Cursor;
use std::time::Duration;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageReader, RgbaImage};
use rune_core::machine::{Attempt, Effects, Seq};
use serde::{Deserialize, Serialize};

use crate::media_adapter::MediaHelperInfo;
use crate::platform::{PlatformCommand, TimerKind};

/// Default pause idle grace window before a paused music compact pill returns to Tier 0 Dormant.
pub const DEFAULT_PAUSE_IDLE_GRACE: Duration = Duration::from_secs(5);

/// Hard pixel dimension cap for decoded album artwork (`<= 180 px`, 16-pixel aligned so
/// `176 × 176 × 4 = 123,904` bytes stays strictly under `126 KB` in both decimal and binary KiB).
pub const ARTWORK_MAX_DIM: u32 = 176;

/// Hard byte cap (`126 KiB`) for decoded straight-alpha RGBA8 artwork buffers.
pub const ARTWORK_MAX_BYTES: usize = 126 * 1024;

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
    pub playback_state: PlaybackState,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub artwork_key: Option<String>,
}

impl MediaTrack {
    /// Estimates current playback position at `now_secs` without any polling timer.
    pub fn estimated_position_at(&self, now_secs: f64) -> f64 {
        estimate_elapsed_secs(
            self.position_secs,
            self.position_timestamp_secs,
            self.duration_secs,
            self.playback_state,
            now_secs,
        )
    }

    /// Returns normalized playback progress in `0.0..=1.0` at `now_secs`.
    pub fn progress_at(&self, now_secs: f64) -> f32 {
        progress_fraction(self.estimated_position_at(now_secs), self.duration_secs)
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

/// Errors produced by Glance's bounded artwork decode pipeline.
#[derive(Debug)]
pub enum ArtworkError {
    Empty,
    InvalidDimensions,
    Decode(String),
}

impl fmt::Display for ArtworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "artwork byte buffer is empty"),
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

    let fingerprint = fnv1a_64(encoded);
    let reader = ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .map_err(|err| ArtworkError::Decode(err.to_string()))?;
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
            base + delta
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
    if !secs.is_finite() || secs <= 0.0 {
        return String::from("0:00");
    }
    let total = secs.floor() as u64;
    let hours = total / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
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

/// Distinguishes native Apple Music/Spotify from system Now Playing reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaSourceSlot {
    Native,
    System,
}

fn source_slot(provider: MediaProvider) -> MediaSourceSlot {
    match provider {
        MediaProvider::AppleMusic | MediaProvider::Spotify => MediaSourceSlot::Native,
        MediaProvider::MediaRemote => MediaSourceSlot::System,
    }
}

/// Event-driven state machine managing active media metadata, OKLCH ambient tint,
/// pause-idle-grace dormancy fencing, transport dispatch, source arbitration, and
/// opt-in MediaRemote mode.
#[derive(Clone, Debug)]
pub struct MediaState {
    track: Option<MediaTrack>,
    native_source: Option<MediaTrack>,
    system_source: Option<MediaTrack>,
    accent: OklchAccent,
    artwork_fingerprint: Option<u64>,
    pause_idle_grace: Duration,
    pause_grace_seq: Seq,
    pending_pause_grace: Option<Attempt>,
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
            native_source: None,
            system_source: None,
            accent: OklchAccent::DEFAULT_NEUTRAL,
            artwork_fingerprint: None,
            pause_idle_grace: DEFAULT_PAUSE_IDLE_GRACE,
            pause_grace_seq: Seq::default(),
            pending_pause_grace: None,
            universal_media_remote,
            helper_info,
            revision: 0,
        }
    }

    pub fn track(&self) -> Option<&MediaTrack> {
        self.track.as_ref()
    }

    pub const fn accent(&self) -> OklchAccent {
        self.accent
    }

    pub const fn has_artwork(&self) -> bool {
        self.artwork_fingerprint.is_some()
    }

    pub const fn artwork_fingerprint(&self) -> Option<u64> {
        self.artwork_fingerprint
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

    pub(crate) fn on_helper_status(&mut self, info: MediaHelperInfo) -> bool {
        if self.helper_info == info {
            return false;
        }
        self.helper_info = info;
        self.revision = self.revision.wrapping_add(1);
        true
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

    pub const fn has_pending_timer(&self) -> bool {
        self.pending_pause_grace.is_some()
    }

    /// Directly configures media state for deterministic headless `--scene` snapshots.
    pub fn set_for_scene(
        &mut self,
        track: Option<MediaTrack>,
        accent: OklchAccent,
        has_artwork: bool,
    ) {
        self.native_source = None;
        self.system_source = None;
        self.track = None;
        if let Some(track) = track {
            match source_slot(track.provider) {
                MediaSourceSlot::Native => self.native_source = Some(track.clone()),
                MediaSourceSlot::System => self.system_source = Some(track.clone()),
            }
            self.track = Some(track);
        }
        self.accent = accent;
        self.artwork_fingerprint = has_artwork.then_some(1);
        self.pending_pause_grace = None;
        let _ = self.pause_grace_seq.next();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Applies an incoming playback metadata/state update and returns `(desired_media_active, effects)`.
    ///
    /// Native Apple Music/Spotify and system Now Playing reports are stored independently and
    /// arbitrated: a playing native source beats a paused system source, a playing system
    /// source beats a paused native source, and a Music/Spotify report on the system path is
    /// deduplicated while the matching native provider has a session.
    pub(crate) fn on_playback_updated(
        &mut self,
        next: MediaTrack,
        currently_active: bool,
    ) -> (bool, Effects<PlatformCommand>) {
        let slot = source_slot(next.provider);
        if slot == MediaSourceSlot::System
            && next.resolved_bundle_id().is_some_and(|bundle| {
                self.native_source
                    .as_ref()
                    .and_then(|native| native.resolved_bundle_id())
                    .is_some_and(|native| native.eq_ignore_ascii_case(bundle))
            })
        {
            return (currently_active, Effects::none());
        }

        match slot {
            MediaSourceSlot::Native => self.native_source = Some(next),
            MediaSourceSlot::System => self.system_source = Some(next),
        }
        self.reconcile_selection(currently_active)
    }

    /// Clears one provider's source slot (e.g. Spotify quit) while leaving other sources intact.
    pub(crate) fn on_source_cleared(
        &mut self,
        provider: MediaProvider,
        currently_active: bool,
    ) -> (bool, Effects<PlatformCommand>) {
        let removed = match source_slot(provider) {
            MediaSourceSlot::Native => self.native_source.take().is_some(),
            MediaSourceSlot::System => self.system_source.take().is_some(),
        };
        if !removed {
            return (currently_active, Effects::none());
        }
        self.reconcile_selection(currently_active)
    }

    /// Clears the active media session (player exited or stopped) and cancels pause grace.
    pub(crate) fn on_playback_cleared(&mut self) -> Effects<PlatformCommand> {
        let had_data = self.track.is_some()
            || self.artwork_fingerprint.is_some()
            || self.native_source.is_some()
            || self.system_source.is_some();
        self.track = None;
        self.native_source = None;
        self.system_source = None;
        self.artwork_fingerprint = None;
        self.accent = OklchAccent::DEFAULT_NEUTRAL;
        if had_data {
            self.revision = self.revision.wrapping_add(1);
        }
        self.cancel_pause_grace()
    }

    /// Arbitration order: playing native > playing system > paused native > paused system.
    /// Stopped or absent sources are never selected.
    fn select_source(&self) -> Option<&MediaTrack> {
        let native = self
            .native_source
            .as_ref()
            .filter(|track| track.playback_state != PlaybackState::Stopped);
        let system = self
            .system_source
            .as_ref()
            .filter(|track| track.playback_state != PlaybackState::Stopped);

        native
            .filter(|track| track.playback_state == PlaybackState::Playing)
            .or_else(|| system.filter(|track| track.playback_state == PlaybackState::Playing))
            .or(native)
            .or(system)
    }

    fn reconcile_selection(&mut self, currently_active: bool) -> (bool, Effects<PlatformCommand>) {
        let previous = self.track.take();
        let selected = self.select_source().cloned();
        let identity_changed = match (&previous, &selected) {
            (None, None) => false,
            (Some(prev), Some(next)) => {
                prev.provider != next.provider
                    || prev.track_id != next.track_id
                    || prev.artwork_key != next.artwork_key
                    || prev.source_bundle_id != next.source_bundle_id
            }
            _ => true,
        };
        if identity_changed {
            self.artwork_fingerprint = None;
            self.accent = OklchAccent::DEFAULT_NEUTRAL;
        }
        if previous != selected {
            self.revision = self.revision.wrapping_add(1);
        }
        self.track = selected;

        let state = self.track.as_ref().map(|track| track.playback_state);
        match state {
            Some(PlaybackState::Playing) => (true, self.cancel_pause_grace()),
            Some(PlaybackState::Paused) => {
                if self.pause_idle_grace.is_zero() {
                    (false, self.cancel_pause_grace())
                } else if currently_active {
                    let effects = if self.pending_pause_grace.is_none() {
                        self.arm_pause_grace()
                    } else {
                        Effects::none()
                    };
                    (true, effects)
                } else {
                    (false, Effects::none())
                }
            }
            Some(PlaybackState::Stopped) | None => (false, self.cancel_pause_grace()),
        }
    }

    fn mirror_selected_track(&mut self) {
        let Some(track) = self.track.clone() else {
            return;
        };
        let slot = match source_slot(track.provider) {
            MediaSourceSlot::Native => self.native_source.as_mut(),
            MediaSourceSlot::System => self.system_source.as_mut(),
        };
        if let Some(entry) = slot
            && entry.provider == track.provider
        {
            *entry = track;
        }
    }

    pub(crate) fn set_universal_media_remote(&mut self, enabled: bool) -> Effects<PlatformCommand> {
        if self.universal_media_remote == enabled {
            return Effects::none();
        }
        self.universal_media_remote = enabled;
        self.helper_info = if enabled {
            MediaHelperInfo::idle()
        } else {
            MediaHelperInfo::disabled()
        };
        self.revision = self.revision.wrapping_add(1);
        Effects::one(PlatformCommand::SetUniversalMediaRemote { enabled })
    }

    /// Updates OKLCH accent & artwork presence when an off-thread artwork decode finishes.
    pub(crate) fn on_artwork_updated(&mut self, accent: OklchAccent, fingerprint: u64) {
        if self.artwork_fingerprint == Some(fingerprint) && self.accent == accent {
            return;
        }
        self.accent = accent;
        self.artwork_fingerprint = Some(fingerprint);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Clears cached artwork presence on Deep Dormant trim while keeping compact track metadata.
    pub(crate) fn clear_artwork_cache(&mut self) {
        if self.artwork_fingerprint.take().is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Handles a user transport action, returning `(Option<desired_media_active>, effects)`.
    pub(crate) fn on_transport(
        &mut self,
        command: MediaCommand,
        now_secs: f64,
        currently_active: bool,
    ) -> (Option<bool>, Effects<PlatformCommand>) {
        let Some(track) = self.track.as_mut() else {
            return (None, Effects::none());
        };
        let provider = track.provider;
        let mut outbound = command;

        match command {
            MediaCommand::PlayPause => {
                let elapsed = track.estimated_position_at(now_secs);
                track.position_secs = elapsed;
                track.position_timestamp_secs = now_secs;
                track.playback_state = match track.playback_state {
                    PlaybackState::Playing => PlaybackState::Paused,
                    PlaybackState::Paused | PlaybackState::Stopped => PlaybackState::Playing,
                };
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::Play => {
                let elapsed = track.estimated_position_at(now_secs);
                track.position_secs = elapsed;
                track.position_timestamp_secs = now_secs;
                track.playback_state = PlaybackState::Playing;
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::Pause => {
                let elapsed = track.estimated_position_at(now_secs);
                track.position_secs = elapsed;
                track.position_timestamp_secs = now_secs;
                track.playback_state = PlaybackState::Paused;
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
                self.revision = self.revision.wrapping_add(1);
                outbound = MediaCommand::Seek {
                    position_secs: clamped,
                };
            }
            MediaCommand::ToggleShuffle => {
                track.shuffle = !track.shuffle;
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::CycleRepeat => {
                track.repeat = track.repeat.next();
                self.revision = self.revision.wrapping_add(1);
            }
            MediaCommand::NextTrack | MediaCommand::PreviousTrack => {}
        }

        // Keep the source slot in sync with optimistic UI state, then re-arbitrate so a
        // paused native player hands the notch over to a still-playing system source.
        self.mirror_selected_track();
        let (desired_active, mut effects) = self.reconcile_selection(currently_active);
        effects.push(PlatformCommand::SendMediaCommand {
            provider,
            command: outbound,
        });
        let transition = (desired_active != currently_active).then_some(desired_active);
        (transition, effects)
    }

    /// Validates a firing `MediaPauseIdleGrace` timer against its fencing [`Attempt`].
    /// Returns `true` when grace legitimately expired and media live activity should go dormant.
    pub(crate) fn on_pause_grace_fired(&mut self, attempt: Attempt) -> bool {
        if self.pending_pause_grace == Some(attempt) && !self.is_playing() {
            self.pending_pause_grace = None;
            true
        } else {
            false
        }
    }

    fn arm_pause_grace(&mut self) -> Effects<PlatformCommand> {
        let attempt = self.pause_grace_seq.next();
        self.pending_pause_grace = Some(attempt);
        Effects::one(PlatformCommand::ScheduleTimer {
            kind: TimerKind::MediaPauseIdleGrace,
            attempt,
            delay: self.pause_idle_grace,
        })
    }

    pub(crate) fn cancel_pause_grace(&mut self) -> Effects<PlatformCommand> {
        if self.pending_pause_grace.take().is_some() {
            let _ = self.pause_grace_seq.next();
            Effects::one(PlatformCommand::CancelTimer {
                kind: TimerKind::MediaPauseIdleGrace,
            })
        } else {
            Effects::none()
        }
    }
}
