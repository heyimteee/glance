//! Durable cover art: stable track identity, a separate artwork identity, and a store
//! that keeps the last good current cover through pause/play, helper restarts, Deep Dormant
//! and reopen.
//!
//! Retention rules are intentionally narrow:
//! - A metadata-only snapshot (same track identity, no artwork bytes) never clears a cover.
//! - A real track change clears the current cover but keeps a tiny bounded recent cache.
//! - A real source clear clears everything.
//! - Deep Dormant drops the recent cache but keeps the current cover.
//! - No-artwork sources get a deterministic generated fallback instead of a blank card.

use std::collections::VecDeque;

use crate::media::{
    ARTWORK_MAX_BYTES, ARTWORK_MAX_DIM, DecodedArtwork, MediaProvider, MediaTrack, OklchAccent,
};

/// Number of recently played covers retained for quick back-to-back track changes.
pub const ARTWORK_RECENT_CACHE_CAP: usize = 2;

/// Delivery dedupe key for artwork crossing the platform boundary.
///
/// Covers are identical across many tracks in one album, so a fingerprint alone is not
/// enough: a new track identity must always receive its cover even when the bytes match
/// the previous track's cover. The reverse is also true: a metadata-only snapshot of the
/// same track must not resend the same bytes to the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtworkDeliveryDedupe {
    last: Option<(MediaIdentity, u64)>,
}

impl ArtworkDeliveryDedupe {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a delivery and returns whether the caller should send it.
    pub fn should_send(&mut self, identity: &MediaIdentity, fingerprint: u64) -> bool {
        if self
            .last
            .as_ref()
            .is_some_and(|(last_identity, last_fingerprint)| {
                last_identity == identity && *last_fingerprint == fingerprint
            })
        {
            return false;
        }
        self.last = Some((identity.clone(), fingerprint));
        true
    }

    /// A real source clear forgets the last delivery so a replay sends its cover again.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Stable identity of one media track, independent of artwork availability and source ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MediaIdentity {
    provider: MediaProvider,
    source: String,
    key: String,
}

impl MediaIdentity {
    /// Derives identity from provider, reporting source and normalized title/artist.
    ///
    /// Source content ids and artwork keys are deliberately excluded: the same track can
    /// arrive with a notification id from one path and a generated id from another, and a
    /// metadata-only snapshot has no artwork key at all. Either way it is the same track.
    pub fn from_track(track: &MediaTrack) -> Self {
        let mut key = format!(
            "{}|{}",
            normalize_identity_text(&track.title),
            normalize_identity_text(&track.artist)
        );
        if track.title.trim().is_empty() && track.artist.trim().is_empty() {
            key = format!(
                "{}|{}",
                normalize_identity_text(&track.album),
                normalize_identity_text(&track.track_id)
            );
        }
        Self {
            provider: track.provider,
            source: track
                .resolved_bundle_id()
                .map(normalize_identity_text)
                .unwrap_or_default(),
            key,
        }
    }

    pub const fn provider(&self) -> MediaProvider {
        self.provider
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

pub(crate) fn normalize_identity_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            last_space = false;
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

/// Identity of a specific piece of artwork, separate from the track that owns it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtworkKey(String);

impl ArtworkKey {
    pub fn from_fingerprint(fingerprint: u64) -> Self {
        Self(format!("fp:{fingerprint}"))
    }

    pub fn from_url(url: impl Into<String>) -> Self {
        Self(format!("url:{}", url.into()))
    }

    pub fn from_track_key(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One stored cover with its owning track identity and artwork identity.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredArtwork {
    pub identity: MediaIdentity,
    pub key: ArtworkKey,
    pub artwork: DecodedArtwork,
}

/// Bounded artwork store for the current cover plus a tiny recent cache.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArtworkStore {
    current: Option<StoredArtwork>,
    recent: VecDeque<StoredArtwork>,
}

impl ArtworkStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Points the store at a new track identity.
    ///
    /// Returns `true` when the visible cover changed. A same-identity call is a no-op, so
    /// metadata-only helper snapshots can call this on every update without erasing art.
    pub fn sync_identity(&mut self, identity: Option<MediaIdentity>) -> bool {
        match identity {
            None => {
                let changed = self.current.take();
                if let Some(cover) = changed {
                    self.push_recent(cover);
                    true
                } else {
                    false
                }
            }
            Some(next) => {
                if self
                    .current
                    .as_ref()
                    .is_some_and(|cover| cover.identity == next)
                {
                    return false;
                }
                let mut changed = false;
                if let Some(previous) = self.current.take() {
                    self.push_recent(previous);
                    changed = true;
                }
                if let Some(index) = self.recent.iter().position(|cover| cover.identity == next) {
                    self.current = self.recent.remove(index);
                    changed = true;
                }
                changed
            }
        }
    }

    /// Stores a decoded cover for `identity`. Returns `true` when the visible cover changed.
    pub fn store(
        &mut self,
        identity: &MediaIdentity,
        key: ArtworkKey,
        artwork: DecodedArtwork,
    ) -> bool {
        if !is_bounded_cover(&artwork) {
            return false;
        }
        if let Some(current) = self.current.as_ref()
            && current.identity == *identity
            && current.key == key
            && current.artwork.fingerprint == artwork.fingerprint
        {
            return false;
        }
        if let Some(previous) = self.current.take() {
            self.push_recent(previous);
        }
        self.current = Some(StoredArtwork {
            identity: identity.clone(),
            key,
            artwork,
        });
        true
    }

    /// Keeps a decoded cover warm for a track that is not selected.
    ///
    /// The cover enters the same bounded recent cache that [`Self::sync_identity`] restores
    /// when that track is selected again; it never replaces the visible current cover and
    /// does not consume more than the existing `current + ARTWORK_RECENT_CACHE_CAP` covers
    /// (each already bounded by `is_bounded_cover`). This is how a cover decoded for the
    /// previous song survives a quick skip back without the producer resending it.
    ///
    /// Returns `true` when a new cover was cached.
    pub fn cache_for_owner(
        &mut self,
        identity: &MediaIdentity,
        key: ArtworkKey,
        artwork: DecodedArtwork,
    ) -> bool {
        if !is_bounded_cover(&artwork) {
            return false;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|current| current.identity == *identity)
        {
            // The owner is the visible track; the caller must use `store` instead.
            return false;
        }
        if self.recent.iter().any(|existing| {
            existing.identity == *identity
                && existing.key == key
                && existing.artwork.fingerprint == artwork.fingerprint
        }) {
            return false;
        }
        self.put_recent(StoredArtwork {
            identity: identity.clone(),
            key,
            artwork,
        });
        true
    }

    /// The current decoded cover, if the store has one for the active track.
    pub fn current(&self) -> Option<&DecodedArtwork> {
        self.current.as_ref().map(|cover| &cover.artwork)
    }

    pub fn current_key(&self) -> Option<&ArtworkKey> {
        self.current.as_ref().map(|cover| &cover.key)
    }

    pub fn has_current(&self) -> bool {
        self.current.is_some()
    }

    pub fn recent_len(&self) -> usize {
        self.recent.len()
    }

    /// A real source clear: no current cover and no resume cache.
    pub fn clear_source(&mut self) -> bool {
        let had_artwork = self.current.take().is_some() || !self.recent.is_empty();
        self.recent.clear();
        had_artwork
    }

    /// Deep Dormant: keep the current cover, release the optional recent cache.
    pub fn trim_for_dormant(&mut self) -> usize {
        let dropped = self.recent.len();
        self.recent.clear();
        dropped
    }

    fn push_recent(&mut self, cover: StoredArtwork) {
        if self
            .recent
            .iter()
            .any(|existing| existing.identity == cover.identity)
        {
            return;
        }
        if self.recent.len() >= ARTWORK_RECENT_CACHE_CAP {
            self.recent.pop_front();
        }
        self.recent.push_back(cover);
    }

    /// Inserts or replaces a recent entry by owner, keeping the cache at its bound.
    fn put_recent(&mut self, cover: StoredArtwork) {
        self.recent
            .retain(|existing| existing.identity != cover.identity);
        if self.recent.len() >= ARTWORK_RECENT_CACHE_CAP {
            self.recent.pop_front();
        }
        self.recent.push_back(cover);
    }
}

fn is_bounded_cover(artwork: &DecodedArtwork) -> bool {
    if artwork.width == 0
        || artwork.height == 0
        || artwork.width > ARTWORK_MAX_DIM
        || artwork.height > ARTWORK_MAX_DIM
    {
        return false;
    }
    let expected = (artwork.width as usize)
        .checked_mul(artwork.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    expected == Some(artwork.rgba.len()) && artwork.rgba.len() <= ARTWORK_MAX_BYTES
}

/// Deterministic generated cover for a source that provides no artwork.
#[derive(Clone, Debug, PartialEq)]
pub struct FallbackCover {
    /// One uppercase initial derived from the title, then artist, else a music glyph.
    pub initial: String,
    /// Bounded pastel accent used by the generated card.
    pub accent: OklchAccent,
}

/// Builds a stable, bounded fallback cover for `track`.
pub fn generated_fallback_cover(track: &MediaTrack) -> FallbackCover {
    let initial = first_initial(&track.title)
        .or_else(|| first_initial(&track.artist))
        .unwrap_or_else(|| "♪".to_string());
    let seed = format!(
        "{}|{}|{}",
        normalize_identity_text(&track.title),
        normalize_identity_text(&track.artist),
        normalize_identity_text(&track.album)
    );
    let hash = fnv1a_64(seed.as_bytes());
    const PASTELS: [f32; 8] = [18.0, 34.0, 52.0, 152.0, 188.0, 212.0, 268.0, 330.0];
    let hue = PASTELS[(hash as usize) % PASTELS.len()] + ((hash >> 8) % 13) as f32 - 6.0;
    FallbackCover {
        initial,
        accent: OklchAccent::new(0.70, 0.14, hue.rem_euclid(360.0)),
    }
}

fn first_initial(text: &str) -> Option<String> {
    text.chars()
        .find(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_uppercase().next().unwrap_or(ch).to_string())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
