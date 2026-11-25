//! Pure parsing and bounded metadata models for the bundled BSD-3 MediaRemote
//! adapter used by the lazy Browser & System Media helper.
//!
//! The adapter prints one JSON object per line (`get` prints a single object; `stream
//! --no-diff` wraps each object in `{"type":"data","diff":false,"payload":{…}}`). Every
//! line and artwork payload is bounded before decoding so a malformed or oversized
//! system Now Playing payload can never grow Glance's heap without limit.

use std::fmt;

use base64::Engine as _;
use serde::Deserialize;

use crate::media::{
    DecodedArtwork, MediaProvider, MediaTrack, PlaybackState, RepeatMode, decode_and_bound_artwork,
};

/// Hard cap on one adapter output line before JSON parsing (4 MiB).
pub const ADAPTER_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Hard cap on one base64-encoded `artworkData` value before decoding (2 MiB).
pub const ADAPTER_MAX_ARTWORK_BYTES: usize = 2 * 1024 * 1024;

/// Maximum retained characters for a single text field supplied by the adapter.
pub const ADAPTER_MAX_TEXT_CHARS: usize = 512;

/// Longest plausible media duration accepted from the adapter (24 hours).
pub const ADAPTER_MAX_DURATION_SECS: f64 = 86_400.0;

/// One parsed adapter output line.
#[derive(Clone, Debug, PartialEq)]
pub enum AdapterEvent {
    /// Blank, malformed, oversized, or unsupported line; drop it without retaining bytes.
    Ignored,
    /// The adapter reports no active now-playing item.
    Cleared,
    /// A bounded track snapshot, optionally with already-decoded artwork.
    Snapshot(Box<AdapterNowPlaying>),
}

/// A system Now Playing snapshot from the adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct AdapterNowPlaying {
    pub track: MediaTrack,
    pub artwork: Option<DecodedArtwork>,
}

/// Health/lifecycle status of the lazy Browser & System Media helper.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaHelperStatus {
    /// Browser & System Media is disabled by the user.
    #[default]
    Disabled,
    /// Enabled, helper stopped, waiting for audio activity.
    Idle,
    /// Audio activity was detected and the adapter is being health-checked.
    Starting,
    /// Adapter process is streaming system Now Playing metadata.
    Active,
    /// Adapter or CoreAudio trigger failed; fail closed until the user re-enables.
    Unavailable,
}

impl MediaHelperStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Idle => "Idle",
            Self::Starting => "Starting",
            Self::Active => "Active",
            Self::Unavailable => "Unavailable",
        }
    }
}

/// Settings-facing helper status paired with the last measured helper RSS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaHelperInfo {
    pub status: MediaHelperStatus,
    pub memory_bytes: Option<u64>,
    pub detail: Option<String>,
}

impl MediaHelperInfo {
    pub const fn disabled() -> Self {
        Self {
            status: MediaHelperStatus::Disabled,
            memory_bytes: None,
            detail: None,
        }
    }

    pub const fn idle() -> Self {
        Self {
            status: MediaHelperStatus::Idle,
            memory_bytes: None,
            detail: None,
        }
    }

    pub const fn starting() -> Self {
        Self {
            status: MediaHelperStatus::Starting,
            memory_bytes: None,
            detail: None,
        }
    }

    pub const fn active(memory_bytes: u64) -> Self {
        Self {
            status: MediaHelperStatus::Active,
            memory_bytes: Some(memory_bytes),
            detail: None,
        }
    }

    pub const fn active_unmeasured() -> Self {
        Self {
            status: MediaHelperStatus::Active,
            memory_bytes: None,
            detail: None,
        }
    }

    pub fn unavailable(reason: impl Into<String>, memory_bytes: Option<u64>) -> Self {
        Self {
            status: MediaHelperStatus::Unavailable,
            memory_bytes,
            detail: Some(bound_text(&reason.into(), 180)),
        }
    }

    pub const fn status_label(&self) -> &'static str {
        self.status.label()
    }

    pub fn memory_mb(&self) -> Option<f64> {
        self.memory_bytes
            .map(|bytes| bytes as f64 / (1024.0 * 1024.0))
    }

    pub const fn is_active(&self) -> bool {
        matches!(self.status, MediaHelperStatus::Active)
    }
}

impl fmt::Display for MediaHelperInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) if !detail.is_empty() => {
                write!(f, "{} · {detail}", self.status.label())
            }
            _ => f.write_str(self.status.label()),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
struct RawPayload {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default, rename = "elapsedTime")]
    elapsed_time: Option<f64>,
    #[serde(default, rename = "bundleIdentifier")]
    bundle_identifier: Option<String>,
    #[serde(default, rename = "contentItemIdentifier")]
    content_item_identifier: Option<String>,
    #[serde(default)]
    playing: Option<bool>,
    #[serde(default, rename = "playbackRate")]
    playback_rate: Option<f64>,
    #[serde(default, rename = "artworkData")]
    artwork_data: Option<String>,
    #[serde(default, rename = "artworkMimeType")]
    artwork_mime_type: Option<String>,
}

/// Parses one bounded adapter output line (`get` payload or `stream` envelope).
///
/// Never retains raw JSON or encoded artwork bytes after returning. Malformed,
/// oversized, or metadata-free payloads are dropped/cleared instead of surfacing an
/// unbounded or partial track.
pub fn parse_adapter_line(line: &str) -> AdapterEvent {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > ADAPTER_MAX_LINE_BYTES {
        return AdapterEvent::Ignored;
    }
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return AdapterEvent::Ignored;
    };
    if !root.is_object() {
        return AdapterEvent::Ignored;
    }
    if root
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|kind| kind != "data")
    {
        return AdapterEvent::Ignored;
    }
    let payload_value = match root.get_mut("payload") {
        Some(payload) if payload.is_object() => std::mem::take(payload),
        Some(_) => return AdapterEvent::Ignored,
        None => root,
    };
    let Ok(raw) = serde_json::from_value::<RawPayload>(payload_value) else {
        return AdapterEvent::Ignored;
    };
    parse_payload(raw)
}

fn parse_payload(raw: RawPayload) -> AdapterEvent {
    let title = raw
        .title
        .as_deref()
        .map(|value| bound_text(value.trim(), ADAPTER_MAX_TEXT_CHARS))
        .unwrap_or_default();
    let artist = raw
        .artist
        .as_deref()
        .map(|value| bound_text(value.trim(), ADAPTER_MAX_TEXT_CHARS))
        .unwrap_or_default();
    let album = raw
        .album
        .as_deref()
        .map(|value| bound_text(value.trim(), ADAPTER_MAX_TEXT_CHARS))
        .unwrap_or_default();

    if title.is_empty() && artist.is_empty() {
        return AdapterEvent::Cleared;
    }

    let bundle_identifier = raw
        .bundle_identifier
        .as_deref()
        .map(str::trim)
        .filter(|bundle| !bundle.is_empty())
        .map(|bundle| bound_text(bundle, ADAPTER_MAX_TEXT_CHARS));
    let source_label = system_source_label(bundle_identifier.as_deref());

    let duration_secs = bounded_secs(raw.duration.unwrap_or(0.0));
    let position_secs = bounded_position(raw.elapsed_time.unwrap_or(0.0), duration_secs);
    let playing = raw.playing.unwrap_or(false) || raw.playback_rate.unwrap_or(0.0) > 0.0;
    let playback_state = if playing {
        PlaybackState::Playing
    } else {
        PlaybackState::Paused
    };

    let track_id = raw
        .content_item_identifier
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| bound_text(id, 256))
        .unwrap_or_else(|| {
            let bundle = bundle_identifier.as_deref().unwrap_or("system");
            bound_text(
                &format!("sys:{bundle}:{title}|{artist}|{album}"),
                ADAPTER_MAX_TEXT_CHARS,
            )
        });

    let artwork = decode_artwork(
        raw.artwork_data.as_deref(),
        raw.artwork_mime_type.as_deref(),
    );

    AdapterEvent::Snapshot(Box::new(AdapterNowPlaying {
        track: MediaTrack {
            provider: MediaProvider::MediaRemote,
            source_bundle_id: bundle_identifier,
            source_label,
            track_id: track_id.clone(),
            title,
            artist,
            album,
            duration_secs,
            position_secs,
            position_timestamp_secs: 0.0,
            playback_state,
            shuffle: false,
            repeat: RepeatMode::Off,
            artwork_key: artwork.as_ref().map(|_| track_id),
        },
        artwork,
    }))
}

fn decode_artwork(data: Option<&str>, mime_type: Option<&str>) -> Option<DecodedArtwork> {
    let data = data.map(str::trim).filter(|data| !data.is_empty())?;
    if data.len() > ADAPTER_MAX_ARTWORK_BYTES {
        return None;
    }
    if mime_type.is_some_and(|mime| !mime.is_empty() && !mime.starts_with("image/")) {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    if decoded.is_empty() || decoded.len() > ADAPTER_MAX_ARTWORK_BYTES {
        return None;
    }
    decode_and_bound_artwork(&decoded).ok()
}

fn bounded_secs(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, ADAPTER_MAX_DURATION_SECS)
    } else {
        0.0
    }
}

fn bounded_position(value: f64, duration_secs: f64) -> f64 {
    let position = bounded_secs(value);
    if duration_secs > 0.0 {
        position.min(duration_secs)
    } else {
        position
    }
}

fn bound_text(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    value.chars().take(max_chars).collect()
}

/// Maps a macOS bundle identifier to a short, human-readable source label.
pub fn system_source_label(bundle_id: Option<&str>) -> String {
    let Some(bundle_id) = bundle_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return "Now Playing".to_string();
    };

    const KNOWN: &[(&str, &str)] = &[
        ("net.imput.helium", "Helium"),
        ("com.google.Chrome", "Google Chrome"),
        ("com.google.Chrome.canary", "Google Chrome Canary"),
        ("com.google.Chrome.beta", "Google Chrome Beta"),
        ("com.apple.Safari", "Safari"),
        (
            "com.apple.SafariTechnologyPreview",
            "Safari Technology Preview",
        ),
        ("company.thebrowser.Browser", "Arc"),
        ("com.brave.Browser", "Brave"),
        ("com.microsoft.edgemac", "Microsoft Edge"),
        ("org.mozilla.firefox", "Firefox"),
        ("com.vivaldi.Vivaldi", "Vivaldi"),
        ("com.operasoftware.Opera", "Opera"),
        ("app.zen-browser.zen", "Zen"),
        ("com.apple.Music", "Music"),
        ("com.spotify.client", "Spotify"),
        ("com.apple.QuickTimePlayerX", "QuickTime Player"),
        ("com.apple.TV", "Apple TV"),
        ("com.apple.iTunes", "iTunes"),
    ];
    if let Some((_, label)) = KNOWN
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(bundle_id))
    {
        return (*label).to_string();
    }

    let tail = bundle_id.rsplit('.').next().unwrap_or(bundle_id).trim();
    if tail.is_empty() || !tail.chars().any(|ch| ch.is_alphabetic()) {
        return "Now Playing".to_string();
    }
    let mut chars = tail.chars();
    let first = chars.next().unwrap_or('N').to_ascii_uppercase();
    format!("{first}{}", chars.as_str())
}
