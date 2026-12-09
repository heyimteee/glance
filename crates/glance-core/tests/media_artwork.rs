//! Stable track identity and durable artwork retention.
//!
//! Track identity is independent of artwork identity. A metadata-only snapshot never
//! erases a good cover; only a real track change or a real source clear does. The last
//! good cover survives pause/play, helper restarts, Deep Dormant and reopen.

use glance_core::media::{
    ARTWORK_MAX_BYTES, ArtworkDeliveryDedupe, ArtworkKey, ArtworkStore, DecodedArtwork,
    MediaIdentity, MediaProvider, MediaTrack, OklchAccent, PlaybackState, RepeatMode,
    bound_rgba_and_extract_accent, generated_fallback_cover,
};

fn track(provider: MediaProvider, track_id: &str, title: &str, artist: &str) -> MediaTrack {
    MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: track_id.into(),
        title: title.into(),
        artist: artist.into(),
        album: "Album".into(),
        duration_secs: 180.0,
        position_secs: 12.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some("irrelevant-art-key".into()),
    }
}

fn artwork(seed: u8) -> DecodedArtwork {
    let rgba = [seed, seed.wrapping_add(8), seed.wrapping_add(16), 255].repeat(16 * 16);
    bound_rgba_and_extract_accent(&rgba, 16, 16).expect("bounded 16x16 artwork")
}

#[test]
fn identity_is_stable_across_artwork_and_source_id_churn() {
    let first = track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    );
    let mut second = first.clone();
    second.track_id = "content-2".into();
    second.artwork_key = None;
    second.position_secs = 92.0;
    second.playback_state = PlaybackState::Paused;

    let a = MediaIdentity::from_track(&first);
    let b = MediaIdentity::from_track(&second);
    assert_eq!(
        a, b,
        "artwork keys, positions and source ids must never define track identity"
    );

    let different_song = track(MediaProvider::MediaRemote, "content-1", "Outro", "M83");
    assert_ne!(a, MediaIdentity::from_track(&different_song));

    let different_source = track(
        MediaProvider::AppleMusic,
        "content-1",
        "Midnight City",
        "M83",
    );
    assert_ne!(a, MediaIdentity::from_track(&different_source));
}

// REG-139: see docs/regressions.md
#[test]
fn metadata_only_snapshots_never_clear_the_current_cover() {
    let id = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    ));
    let mut store = ArtworkStore::new();
    store.sync_identity(Some(id.clone()));
    let cover = artwork(120);
    let fingerprint = cover.fingerprint;
    assert!(store.store(&id, ArtworkKey::from_fingerprint(fingerprint), cover));
    assert!(store.has_current());

    // Helper restart / pause / play all arrive as metadata-only snapshots with the same
    // stable identity and no artwork bytes. None of them may erase the cover.
    for _ in 0..3 {
        assert!(!store.sync_identity(Some(id.clone())));
        assert!(store.has_current());
    }
    assert_eq!(
        store.current().map(|art| art.fingerprint),
        Some(fingerprint)
    );
}

#[test]
fn a_real_track_change_clears_the_current_cover_but_keeps_a_bounded_recent_cache() {
    let a = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    ));
    let b = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-2",
        "Outro",
        "M83",
    ));
    let mut store = ArtworkStore::new();
    store.sync_identity(Some(a.clone()));
    let cover = artwork(120);
    let fingerprint = cover.fingerprint;
    store.store(&a, ArtworkKey::from_fingerprint(fingerprint), cover);

    assert!(store.sync_identity(Some(b)));
    assert!(
        !store.has_current(),
        "a new track with metadata-only artwork must show the fallback, not the old cover"
    );
    assert!(store.recent_len() >= 1);

    // Skipping back to the previous track reuses the tiny recent cache without a new decode.
    assert!(store.sync_identity(Some(a)));
    assert_eq!(
        store.current().map(|art| art.fingerprint),
        Some(fingerprint)
    );
}

#[test]
fn source_clear_and_deep_dormant_have_intentionally_different_retention() {
    let a = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    ));
    let b = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-2",
        "Outro",
        "M83",
    ));
    let mut store = ArtworkStore::new();
    store.sync_identity(Some(a.clone()));
    let cover = artwork(120);
    let fingerprint = cover.fingerprint;
    store.store(&a, ArtworkKey::from_fingerprint(fingerprint), cover);
    store.sync_identity(Some(b));

    // Deep Dormant keeps the current cover but can drop the recent cache.
    let trimmed = store.trim_for_dormant();
    assert!(trimmed >= 1);
    assert!(!store.has_current(), "track B had no artwork");
    assert_eq!(store.recent_len(), 0);

    // Returning to A after the recent cache was trimmed requires a fresh decode.
    store.sync_identity(Some(a.clone()));
    assert!(!store.has_current());

    let fresh = artwork(120);
    store.store(&a, ArtworkKey::from_fingerprint(fresh.fingerprint), fresh);
    assert!(store.clear_source());
    assert!(!store.has_current());
    assert_eq!(store.recent_len(), 0);
}

#[test]
fn deep_dormant_retains_the_current_cover_itself() {
    let a = MediaIdentity::from_track(&track(
        MediaProvider::AppleMusic,
        "persistent-1",
        "Midnight City",
        "M83",
    ));
    let mut store = ArtworkStore::new();
    store.sync_identity(Some(a.clone()));
    let cover = artwork(30);
    let fingerprint = cover.fingerprint;
    store.store(&a, ArtworkKey::from_fingerprint(fingerprint), cover);

    store.trim_for_dormant();
    assert!(store.has_current());
    assert_eq!(
        store.current().map(|art| art.fingerprint),
        Some(fingerprint)
    );
}

#[test]
fn artwork_store_rejects_buffers_beyond_the_one_cover_byte_budget() {
    let a = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    ));
    let mut store = ArtworkStore::new();
    store.sync_identity(Some(a.clone()));
    let oversized = DecodedArtwork {
        width: 400,
        height: 400,
        rgba: vec![0; ARTWORK_MAX_BYTES + 1],
        accent: OklchAccent::default(),
        fingerprint: 3,
    };
    assert!(!store.store(&a, ArtworkKey::from_fingerprint(3), oversized));
    assert!(!store.has_current());
}

// REG-120: see docs/regressions.md
#[test]
fn artwork_delivery_dedupe_sends_on_track_change_even_for_the_same_cover_bytes() {
    let a = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-1",
        "Midnight City",
        "M83",
    ));
    let b = MediaIdentity::from_track(&track(
        MediaProvider::MediaRemote,
        "content-2",
        "Outro",
        "M83",
    ));
    let fingerprint = artwork(120).fingerprint;
    let mut dedupe = ArtworkDeliveryDedupe::new();

    assert!(dedupe.should_send(&a, fingerprint));
    assert!(
        !dedupe.should_send(&a, fingerprint),
        "a metadata-only snapshot of the same track must not resend the cover"
    );
    assert!(
        dedupe.should_send(&b, fingerprint),
        "a new track identity must receive its cover even when the bytes match"
    );

    // A real source clear resets delivery so replaying the track sends the cover again.
    dedupe.reset();
    assert!(dedupe.should_send(&a, fingerprint));
}

#[test]
fn generated_fallback_is_stable_bounded_and_never_blank() {
    let with_title = track(
        MediaProvider::MediaRemote,
        "content-1",
        "midnight city",
        "M83",
    );
    let fallback = generated_fallback_cover(&with_title);
    assert_eq!(fallback.initial, "M");
    assert!((0.0..=1.0).contains(&fallback.accent.l));
    assert!(fallback.accent.c > 0.0 && fallback.accent.c <= 0.22);
    assert!((0.0..360.0).contains(&fallback.accent.h_deg));
    assert_eq!(
        fallback,
        generated_fallback_cover(&with_title),
        "fallback identity must be deterministic"
    );

    let mut no_title = with_title.clone();
    no_title.title = "   ".into();
    assert_eq!(generated_fallback_cover(&no_title).initial, "M");

    let mut nothing = with_title.clone();
    nothing.title.clear();
    nothing.artist.clear();
    assert_eq!(generated_fallback_cover(&nothing).initial, "♪");

    let other = track(MediaProvider::MediaRemote, "content-2", "Outro", "M83");
    assert_ne!(
        generated_fallback_cover(&other).accent,
        fallback.accent,
        "different tracks should not share the exact same generated cover tint"
    );
}
