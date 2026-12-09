//! Pure parsing and bounded metadata models for the bundled BSD-3 MediaRemote
//! adapter used by the lazy Browser & System Media helper.
//!
//! The adapter prints one JSON object per line (`get` prints a single object; `stream
//! --no-diff` wraps each object in `{"type":"data","diff":false,"payload":{…}}`). Every
//! line and artwork payload is bounded before decoding so a malformed or oversized
//! system Now Playing payload can never grow Glance's heap without limit.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Instant;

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
    /// Bounded `http(s)` artwork URL when the source supplies a link instead of bytes.
    pub artwork_url: Option<String>,
    /// Bounded source mime type (`image/*`) when supplied.
    pub artwork_mime_type: Option<String>,
    /// Whether the payload actually carried a usable elapsed time.
    ///
    /// Metadata-only events must not look like a seek to `0:00`.
    pub position_known: bool,
    /// Local monotonic receipt instant.
    pub captured_at: Instant,
    /// Adapter-reported wall-clock instant at which `track.position_secs` was measured.
    ///
    /// The adapter's `timestamp`/`timestampEpochMicros` is a measurement instant, not a
    /// metadata-change time. Elapsed time is advanced from it to local receipt with
    /// [`Self::measured_age_secs`].
    pub measured_at_epoch_secs: Option<f64>,
}

impl AdapterNowPlaying {
    /// Age of the adapter's measurement at a local wall-clock receipt instant.
    ///
    /// The timestamp is a measurement instant, not a metadata-change time (spec #52), so its
    /// age advances playback time to receipt. Chromium-based browsers (Helium, Chrome) only
    /// publish `elapsedTime` on play/seek/pause, stamped with that instant: during normal
    /// playback the age is minutes, and it is still the correct measurement age. Any age
    /// `>= 0` is therefore usable; a future timestamp (wall-clock step, helper clock skew)
    /// yields age `0`, so a bad clock can never seek the label forward or back. An absent or
    /// non-finite timestamp returns `None`, and the caller falls back to its own capture
    /// latency.
    pub fn measured_age_secs(&self, receipt_epoch_secs: f64) -> Option<f64> {
        let measured = self.measured_at_epoch_secs?;
        if !measured.is_finite() || !receipt_epoch_secs.is_finite() {
            return None;
        }
        let age = receipt_epoch_secs - measured;
        if !age.is_finite() {
            return None;
        }
        Some(age.max(0.0))
    }
}

/// Health/lifecycle status of the lazy Browser & System Media helper.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaHelperStatus {
    /// Browser & System Media is disabled by the user.
    #[default]
    Disabled,
    /// Enabled, helper stopped, waiting for audio activity or a notch probe.
    Idle,
    /// A now-playing probe is in flight after the notch opened/woke.
    Probing,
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
            Self::Probing => "Probing",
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

    pub const fn probing() -> Self {
        Self {
            status: MediaHelperStatus::Probing,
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
    #[serde(default, rename = "durationMicros")]
    duration_micros: Option<f64>,
    #[serde(default, rename = "elapsedTime")]
    elapsed_time: Option<f64>,
    #[serde(default, rename = "elapsedTimeMicros")]
    elapsed_time_micros: Option<f64>,
    /// ISO-8601 measurement instant (`--micros` replaces it with `timestampEpochMicros`).
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default, rename = "timestampEpochMicros")]
    timestamp_epoch_micros: Option<f64>,
    #[serde(default, rename = "bundleIdentifier")]
    bundle_identifier: Option<String>,
    #[serde(default, rename = "contentItemIdentifier")]
    content_item_identifier: Option<String>,
    #[serde(default)]
    playing: Option<bool>,
    #[serde(default, rename = "playbackRate")]
    playback_rate: Option<f64>,
    /// MediaRemoteAdapter `shuffleMode` (`1`=off, `2`=titles, `3`=albums); absent when the
    /// source (e.g. a browser MediaSession) does not report shuffle at all.
    #[serde(default, rename = "shuffleMode")]
    shuffle_mode: Option<i32>,
    /// MediaRemoteAdapter `repeatMode` (`1`=off, `2`=one, `3`=all/playlist); absent when
    /// the source does not report repeat.
    #[serde(default, rename = "repeatMode")]
    repeat_mode: Option<i32>,
    #[serde(default, rename = "artworkData")]
    artwork_data: Option<String>,
    #[serde(default, rename = "artworkUrl")]
    artwork_url: Option<String>,
    #[serde(default, rename = "artworkMimeType")]
    artwork_mime_type: Option<String>,
}

/// Parses one bounded adapter output line (`get` payload or `stream` envelope).
///
/// Never retains raw JSON or encoded artwork bytes after returning. Malformed,
/// oversized, or metadata-free payloads are dropped/cleared instead of surfacing an
/// unbounded or partial track.
pub fn parse_adapter_line(line: &str) -> AdapterEvent {
    parse_adapter_line_at(line, Instant::now())
}

/// Parses one adapter line, stamping the local monotonic receipt instant.
///
/// The adapter's own `timestamp` is retained as a **measurement instant** on another clock
/// ([`AdapterNowPlaying::measured_at_epoch_secs`]), never as app time. Its age advances the
/// position to the local receipt instant; the clock itself remains monotonic and local.
pub fn parse_adapter_line_at(line: &str, captured_at: Instant) -> AdapterEvent {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > ADAPTER_MAX_LINE_BYTES {
        return AdapterEvent::Ignored;
    }
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return AdapterEvent::Ignored;
    };
    if root.is_null() {
        return AdapterEvent::Cleared;
    }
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
        Some(payload) if payload.is_null() => return AdapterEvent::Cleared,
        Some(_) => return AdapterEvent::Ignored,
        None => root,
    };
    let Ok(raw) = serde_json::from_value::<RawPayload>(payload_value) else {
        return AdapterEvent::Ignored;
    };
    parse_payload(raw, captured_at)
}

fn parse_payload(raw: RawPayload, captured_at: Instant) -> AdapterEvent {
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

    let duration_secs = bounded_secs(
        raw.duration_micros
            .filter(|micros| micros.is_finite())
            .map(|micros| micros / 1_000_000.0)
            .or(raw.duration)
            .unwrap_or(0.0),
    );
    let elapsed_secs = raw
        .elapsed_time_micros
        .filter(|micros| micros.is_finite())
        .map(|micros| micros / 1_000_000.0)
        .or(raw.elapsed_time.filter(|position| position.is_finite()));
    let position_known = elapsed_secs.is_some();
    let position_secs = bounded_position(elapsed_secs.unwrap_or(0.0), duration_secs);
    let measured_at_epoch_secs = raw
        .timestamp_epoch_micros
        .filter(|micros| micros.is_finite() && *micros > 0.0)
        .map(|micros| micros / 1_000_000.0)
        .or_else(|| raw.timestamp.as_deref().and_then(parse_iso8601_utc_secs))
        .filter(|epoch| epoch.is_finite() && *epoch > 0.0);
    let playing = raw.playing.unwrap_or(false) || raw.playback_rate.unwrap_or(0.0) > 0.0;
    let playback_state = if playing {
        PlaybackState::Playing
    } else {
        PlaybackState::Paused
    };
    let playback_rate = if playing {
        raw.playback_rate
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .unwrap_or(1.0)
            .clamp(0.1, 4.0)
    } else {
        0.0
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
                &format!("sys:{bundle}:{title}|{artist}"),
                ADAPTER_MAX_TEXT_CHARS,
            )
        });

    let artwork = decode_artwork(
        raw.artwork_data.as_deref(),
        raw.artwork_mime_type.as_deref(),
    );
    let artwork_mime_type = bounded_mime_type(raw.artwork_mime_type.as_deref());
    let mime_blocks_url = raw
        .artwork_mime_type
        .as_deref()
        .is_some_and(|mime| !mime.trim().is_empty())
        && artwork_mime_type.is_none();
    let artwork_url = bounded_artwork_url(
        raw.artwork_url.as_deref(),
        artwork.is_some() || mime_blocks_url,
    );
    let artwork_key = artwork
        .as_ref()
        .map(|art| format!("fp:{}", art.fingerprint))
        .or_else(|| artwork_url.as_ref().map(|url| format!("url:{url}")));

    // Spec #88 US25: shuffle/repeat are known only when the adapter actually reported them.
    // Browser MediaSessions emit neither key, so they stay `None` instead of the fabricated
    // `false`/`Off` the player pane used to render as dead controls.
    let shuffle = match raw.shuffle_mode {
        Some(1) => Some(false),
        Some(2 | 3) => Some(true),
        _ => None,
    };
    let repeat = match raw.repeat_mode {
        Some(1) => Some(RepeatMode::Off),
        Some(2) => Some(RepeatMode::One),
        Some(3) => Some(RepeatMode::All),
        _ => None,
    };

    AdapterEvent::Snapshot(Box::new(AdapterNowPlaying {
        track: MediaTrack {
            provider: MediaProvider::MediaRemote,
            source_bundle_id: bundle_identifier,
            source_label,
            track_id,
            title,
            artist,
            album,
            duration_secs,
            position_secs,
            position_timestamp_secs: 0.0,
            position_known,
            playback_state,
            playback_rate,
            shuffle,
            repeat,
            artwork_key,
        },
        artwork,
        artwork_url,
        artwork_mime_type,
        position_known,
        captured_at,
        measured_at_epoch_secs,
    }))
}

fn bounded_artwork_url(value: Option<&str>, have_bytes: bool) -> Option<String> {
    if have_bytes {
        return None;
    }
    let url = value.map(str::trim).filter(|url| !url.is_empty())?;
    if !artwork_url_is_fetchable(url) {
        return None;
    }
    Some(url.to_string())
}

/// Whether an adapter/native artwork URL is safe to hand to the bounded HTTPS fetcher.
///
/// Requires HTTPS, a bounded length, no embedded credentials, a dotted public host and no
/// literal private, loopback, link-local or unique-local address. DNS names are not
/// resolved here; the transport additionally refuses non-HTTPS schemes.
pub fn artwork_url_is_fetchable(url: &str) -> bool {
    const MAX_URL_CHARS: usize = 2_048;
    if url.is_empty()
        || url.len() > MAX_URL_CHARS
        || url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    let Some(host) = https_url_host(url) else {
        return false;
    };
    if let Ok(address) = host.parse::<IpAddr>() {
        return match address {
            IpAddr::V4(address) => is_public_ipv4(address),
            IpAddr::V6(address) => is_public_ipv6(address),
        };
    }

    let host = host.trim_end_matches('.').to_ascii_lowercase();
    !(host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || !host.contains('.')
        || host.chars().all(|ch| ch.is_ascii_digit()))
}

fn https_url_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.is_empty())?;
    if authority.contains('@') {
        return None;
    }
    if let Some(bracketed) = authority.strip_prefix('[') {
        let end = bracketed.find(']')?;
        let after = &bracketed[end + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        return Some(&bracketed[..end]);
    }
    if authority.matches(':').count() > 1 {
        return None;
    }
    authority.split(':').next().filter(|host| !host.is_empty())
}

fn is_public_ipv4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    !address.is_unspecified()
        && !address.is_loopback()
        && !address.is_private()
        && !address.is_link_local()
        && !address.is_broadcast()
        && !address.is_multicast()
        && octets[0] != 0
        // Shared address space (100.64/10), IETF protocol assignments, benchmarking and
        // reserved class E ranges are not public media hosts either.
        && !(octets[0] == 100 && (64..=127).contains(&octets[1]))
        && !(octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        && !(octets[0] == 198 && (18..=19).contains(&octets[1]))
        && octets[0] < 224
}

fn is_public_ipv6(address: Ipv6Addr) -> bool {
    !address.is_unspecified()
        && !address.is_loopback()
        && !address.is_multicast()
        && !address.is_unique_local()
        && !address.is_unicast_link_local()
        && address.to_ipv4_mapped().is_none_or(is_public_ipv4)
}

fn bounded_mime_type(value: Option<&str>) -> Option<String> {
    let mime = value.map(str::trim).filter(|mime| !mime.is_empty())?;
    if mime.len() > 64 || !mime.starts_with("image/") {
        return None;
    }
    Some(mime.to_string())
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

/// Parses the adapter's UTC `YYYY-MM-DDTHH:MM:SS[.ffffff]Z` measurement timestamp.
///
/// The vendored adapter emits whole-second ISO-8601 by default and epoch microseconds
/// when `--micros` is used. Dates are validated before conversion so a malformed payload
/// cannot produce a plausible-looking but wrong playback age.
fn parse_iso8601_utc_secs(value: &str) -> Option<f64> {
    let value = value.trim();
    if !(20..=40).contains(&value.len()) || !value.ends_with('Z') {
        return None;
    }
    let body = &value[..value.len() - 1];
    let (date, time) = body.split_once('T').or_else(|| body.split_once(' '))?;

    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: u32 = date_parts.next()?.parse().ok()?;
    let day: u32 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some()
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }

    let mut time_parts = time.split(':');
    let hour: u32 = time_parts.next()?.parse().ok()?;
    let minute: u32 = time_parts.next()?.parse().ok()?;
    let second: f64 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some() || hour > 23 || minute > 59 || !(0.0..60.0).contains(&second) {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(days as f64 * 86_400.0 + f64::from(hour) * 3_600.0 + f64::from(minute) * 60.0 + second)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days since the Unix epoch for a proleptic Gregorian civil date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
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
        ("com.apple.podcasts", "Podcasts"),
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
