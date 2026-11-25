use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::media::{
    ARTWORK_MAX_DIM, MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode,
    bound_rgba_and_extract_accent,
};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::music::{
    KEY_COMPACT_ART, KEY_COMPACT_SPECTRUM, KEY_EXPANDED_ART, KEY_MUSIC_BTN_NEXT,
    KEY_MUSIC_BTN_PLAY_PAUSE, KEY_MUSIC_BTN_PREV, KEY_MUSIC_BTN_REPEAT, KEY_MUSIC_BTN_SHUFFLE,
    KEY_MUSIC_CARD, KEY_MUSIC_FALLBACK_ART, KEY_MUSIC_META_SUBTITLE, KEY_MUSIC_SEEK_BAR,
    KEY_MUSIC_SEEK_FILL, KEY_MUSIC_SOURCE_LABEL, SCRUBBER_TICK_SECS,
};
use glance_ui::notch_shell::{KEY_NOTCH_CORE, NotchShellState, on_key, poll, view};
use rune::{Env, Runtime};

fn make_runtime() -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
        .with_command_sink(Arc::new(move |cmd| {
            if let Ok(mut guard) = sink_log.lock() {
                guard.push(cmd);
            }
        }));

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, commands)
}

fn sample_track(state: PlaybackState) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "am-42".into(),
        title: "Starboy".into(),
        artist: "The Weeknd".into(),
        album: "Starboy".into(),
        duration_secs: 230.0,
        position_secs: 46.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: state,
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: Some("am-art-42".into()),
    }
}

fn sample_large_artwork() -> glance_core::media::DecodedArtwork {
    let rgba = [235u8, 45, 90, 255].repeat(256 * 256);
    bound_rgba_and_extract_accent(&rgba, 256, 256).expect("bound 256x256 RGBA artwork")
}

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 60.0).ceil() as usize;
    let dt = 1.0 / 60.0;
    for _ in 0..steps {
        rt.frame(dt);
    }
}

fn click_key(rt: &mut Runtime<NotchShellState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?} to be presented"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
}

fn assert_contained_in(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} rect {child:?} overflows parent {parent:?}"
    );
}

#[test]
fn compact_music_pill_renders_bounded_art_and_4bar_live_spectrum_inside_concave_bounds() {
    let (mut rt, _commands) = make_runtime();
    let art = sample_large_artwork();
    assert_eq!(art.width, ARTWORK_MAX_DIM);
    assert_eq!(art.height, ARTWORK_MAX_DIM);

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.set_artwork(art, tx);
    });
    step_seconds(&mut rt, 0.5);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        rt.state.artwork_pixel_size(),
        (ARTWORK_MAX_DIM, ARTWORK_MAX_DIM)
    );
    assert!(
        rt.wake_deadline().is_some(),
        "playing compact pill must schedule live spectrum ticks"
    );

    let (core_rect, _) = rt.presented(KEY_NOTCH_CORE).expect("notch core");
    let (art_rect, _) = rt.presented(KEY_COMPACT_ART).expect("compact mini art");
    let (spec_rect, _) = rt
        .presented(KEY_COMPACT_SPECTRUM)
        .expect("compact 4-bar spectrum");
    assert_contained_in(art_rect, core_rect, KEY_COMPACT_ART);
    assert_contained_in(spec_rect, core_rect, KEY_COMPACT_SPECTRUM);
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Confirm 4-bar GPU Live spectrum actually moves without view rebuilds.
    let before_bars: Vec<[f32; 4]> = (0..4)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("spectrum bar")
                .0
        })
        .collect();
    step_seconds(&mut rt, 0.25);
    let after_bars: Vec<[f32; 4]> = (0..4)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("spectrum bar")
                .0
        })
        .collect();
    assert_ne!(
        before_bars, after_bars,
        "live 4-bar spectrum heights must animate while playing"
    );
}

#[test]
fn expanded_music_player_renders_controls_and_dispatches_transport_without_collapsing() {
    let (mut rt, commands) = make_runtime();
    let art = sample_large_artwork();

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.set_artwork(art, tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);

    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    let (card_rect, _) = rt.presented(KEY_MUSIC_CARD).expect("slot-media card");
    for key in [
        KEY_EXPANDED_ART,
        KEY_MUSIC_SEEK_BAR,
        KEY_MUSIC_SEEK_FILL,
        KEY_MUSIC_BTN_SHUFFLE,
        KEY_MUSIC_BTN_PREV,
        KEY_MUSIC_BTN_PLAY_PAUSE,
        KEY_MUSIC_BTN_NEXT,
        KEY_MUSIC_BTN_REPEAT,
    ] {
        let (rect, _) = rt
            .presented(key)
            .unwrap_or_else(|| panic!("expected music UI element {key:?}"));
        assert_contained_in(rect, card_rect, key);
    }
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Clicking each transport control dispatches SendMediaCommand without collapsing notch.
    commands.lock().expect("commands lock").clear();
    for (key, expected) in [
        (KEY_MUSIC_BTN_SHUFFLE, MediaCommand::ToggleShuffle),
        (KEY_MUSIC_BTN_PREV, MediaCommand::PreviousTrack),
        (KEY_MUSIC_BTN_PLAY_PAUSE, MediaCommand::PlayPause),
        (KEY_MUSIC_BTN_NEXT, MediaCommand::NextTrack),
        (KEY_MUSIC_BTN_REPEAT, MediaCommand::CycleRepeat),
    ] {
        click_key(&mut rt, key);
        assert!(
            rt.state.machine().is_expanded(),
            "clicking {key} must keep expanded notch open"
        );
        assert!(
            commands
                .lock()
                .expect("commands lock")
                .contains(&PlatformCommand::SendMediaCommand {
                    provider: MediaProvider::AppleMusic,
                    command: expected,
                }),
            "clicking {key} must emit {expected:?}"
        );
    }
}

#[test]
fn scrubbing_seek_bar_emits_clamped_seek_command_without_collapsing_notch() {
    let (mut rt, commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    commands.lock().expect("commands lock").clear();

    let (bar_rect, _) = rt.presented(KEY_MUSIC_SEEK_BAR).expect("seek bar");
    let start_x = bar_rect[0] + bar_rect[2] * 0.2;
    let target_x = bar_rect[0] + bar_rect[2] * 0.5;
    let mid_y = bar_rect[1] + bar_rect[3] * 0.5;

    rt.pointer_move(start_x, mid_y);
    rt.pointer_down(start_x, mid_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(target_x, mid_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(target_x, mid_y);
    rt.frame(1.0 / 60.0);

    assert!(rt.state.machine().is_expanded());
    let seek_pos = commands
        .lock()
        .expect("commands lock")
        .iter()
        .find_map(|cmd| match cmd {
            PlatformCommand::SendMediaCommand {
                provider: MediaProvider::AppleMusic,
                command: MediaCommand::Seek { position_secs },
            } => Some(*position_secs),
            _ => None,
        })
        .expect("scrubbing seek bar must emit SendMediaCommand::Seek");

    // 50% of 230.0s = 115.0s (allow small subpixel tolerance).
    assert!(
        (seek_pos - 115.0).abs() <= 5.0,
        "expected seek near 115s, got {seek_pos:.2}s"
    );
}

#[test]
fn paused_player_has_zero_timers_and_deep_dormant_trims_reused_artwork_slot() {
    let (mut rt, _commands) = make_runtime();
    rt.state
        .machine_mut()
        .media_mut()
        .set_pause_idle_grace(Duration::ZERO);
    let art = sample_large_artwork();

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.set_artwork(art, tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert!(rt.wake_deadline().is_some());

    // Pause while expanded -> ZERO animation/seek timers re-arm once any previously queued
    // scrubber wake passes!
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Paused)),
            tx,
        );
    });
    step_seconds(&mut rt, SCRUBBER_TICK_SECS + 0.15);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "paused music player must schedule zero timers and zero redraws"
    );

    // Force Deep Dormant -> trims the single reused artwork GPU pixel slot back to 1x1.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    rt.frame(1.0 / 60.0);
    // The one-shot park-settle frame lands the closed shell before hiding the surface.
    step_seconds(&mut rt, 0.05);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(rt.wake_deadline(), None);
    assert_eq!(
        rt.state.artwork_pixel_size(),
        (1, 1),
        "Deep Dormant must trim the reused artwork Pixels slot"
    );
}

#[test]
fn compact_music_spectrum_burst_settles_to_zero_wakes_and_rearms_on_track_change() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });

    // During the 1.8s intro burst, live ticks run and spectrum bars animate.
    step_seconds(&mut rt, 0.4);
    assert!(
        rt.wake_deadline().is_some(),
        "compact music must tick during the 1.8s kinetic intro burst"
    );

    // After the 1.8s burst completes, bars settle to poised equilibrium with ZERO continuous wakes
    // so Apple Silicon AGXMetalG16G reclaims its driver pool cleanly.
    step_seconds(&mut rt, 1.7);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "after 1.8s burst settles, compact music must schedule ZERO continuous GPU wakes"
    );
    let settled_bars: Vec<[f32; 4]> = (0..4)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("settled spectrum bar")
                .0
        })
        .collect();
    // Settled playing bars remain distinctly elevated above minimal resting bars.
    assert!(
        settled_bars.iter().any(|r| r[3] >= 7.0),
        "settled playing equilibrium waveform should remain visibly poised: {settled_bars:?}"
    );

    // Changing tracks immediately re-arms a fresh 1.8s kinetic burst!
    let mut next_track = sample_track(PlaybackState::Playing);
    next_track.track_id = "am-99".into();
    next_track.title = "Blinding Lights".into();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(next_track), tx);
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.wake_deadline().is_some(),
        "changing track must re-arm the 1.8s kinetic equalizer burst"
    );
}

fn system_media_track(bundle: Option<&str>, label: &str, state: PlaybackState) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: bundle.map(str::to_string),
        source_label: label.into(),
        track_id: format!("system:{}", label.to_ascii_lowercase()),
        title: "Lofi Beats".into(),
        artist: "Chill Channel".into(),
        album: "YouTube".into(),
        duration_secs: 3_600.0,
        position_secs: 120.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: state,
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: None,
    }
}

fn element_text(rt: &Runtime<NotchShellState>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .and_then(|el| el.text)
        .unwrap_or_else(|| panic!("expected text for {key:?}"))
}

fn element_label(rt: &Runtime<NotchShellState>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .and_then(|el| el.label)
        .unwrap_or_else(|| panic!("expected label for {key:?}"))
}

#[test]
fn compact_and_expanded_music_use_real_source_labels() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(system_media_track(
                Some("net.imput.helium"),
                "Helium",
                PlaybackState::Playing,
            )),
            tx,
        );
    });
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(element_label(&rt, "notch-compact-inner"), "Helium");

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(element_text(&rt, KEY_MUSIC_SOURCE_LABEL), "Helium");
}

#[test]
fn unknown_system_source_falls_back_to_now_playing_in_both_views() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(system_media_track(
                None,
                "",
                PlaybackState::Playing,
            )),
            tx,
        );
    });
    step_seconds(&mut rt, 0.4);
    assert_eq!(element_label(&rt, "notch-compact-inner"), "Now Playing");

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(element_text(&rt, KEY_MUSIC_SOURCE_LABEL), "Now Playing");
}

#[test]
fn paused_native_source_keeps_source_label_visible_with_paused_status() {
    let (mut rt, _commands) = make_runtime();
    let mut track = sample_track(PlaybackState::Paused);
    track.artist.clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);

    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(element_text(&rt, KEY_MUSIC_META_SUBTITLE), "Apple Music");
    assert_eq!(element_text(&rt, KEY_MUSIC_SOURCE_LABEL), "Paused");
}

#[test]
fn no_artwork_source_renders_a_generated_initial_cover_instead_of_a_blank_card() {
    let (mut rt, _commands) = make_runtime();
    let mut track = sample_track(PlaybackState::Playing);
    track.artwork_key = None;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
    });
    step_seconds(&mut rt, 0.4);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(!rt.state.machine().media().has_artwork());
    assert!(
        rt.presented(KEY_MUSIC_FALLBACK_ART).is_some(),
        "a track without artwork must show the generated fallback cover"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.6);
    let (card, _) = rt.presented(KEY_MUSIC_CARD).expect("expanded music card");
    let (fallback, _) = rt
        .presented(KEY_MUSIC_FALLBACK_ART)
        .expect("expanded generated fallback cover");
    assert_contained_in(fallback, card, KEY_MUSIC_FALLBACK_ART);
}

#[test]
fn metadata_only_track_updates_keep_the_uploaded_cover_and_deep_reopen_reuploads_it() {
    let (mut rt, _commands) = make_runtime();
    let art = sample_large_artwork();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.set_artwork(art, tx);
    });
    step_seconds(&mut rt, 0.4);
    assert_eq!(
        rt.state.artwork_pixel_size(),
        (ARTWORK_MAX_DIM, ARTWORK_MAX_DIM)
    );

    // Same stable track, no artwork key, no bytes: a metadata-only snapshot.
    let mut metadata_only = sample_track(PlaybackState::Paused);
    metadata_only.artwork_key = None;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(metadata_only), tx);
    });
    step_seconds(&mut rt, 0.1);
    assert!(
        rt.state.machine().media().has_artwork(),
        "metadata-only snapshots must preserve the retained cover"
    );
    assert_eq!(
        rt.state.artwork_pixel_size(),
        (ARTWORK_MAX_DIM, ARTWORK_MAX_DIM),
        "metadata-only snapshots must not clear the uploaded GPU cover"
    );

    // Deep Dormant releases the GPU slot but the durable store keeps the 126 KB cover.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    step_seconds(&mut rt, 0.1);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(rt.state.artwork_pixel_size(), (1, 1));
    assert!(rt.state.machine().media().has_artwork());

    // Reopen: the cover is re-uploaded from the store without another decode/event.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        rt.state.artwork_pixel_size(),
        (ARTWORK_MAX_DIM, ARTWORK_MAX_DIM),
        "reopening after Deep Dormant must re-upload the retained cover"
    );
    assert_eq!(
        rt.state.machine().media().artwork_fingerprint(),
        Some(art_fingerprint(&rt.state)),
    );
    assert!(rt.presented(KEY_EXPANDED_ART).is_some());
}

fn art_fingerprint(state: &NotchShellState) -> u64 {
    state
        .machine()
        .media()
        .artwork_fingerprint()
        .expect("retained artwork fingerprint")
}

#[test]
fn expanded_playing_scrubber_keeps_the_fifteen_second_cadence_until_ticket_30() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    let deadline = rt
        .wake_deadline()
        .expect("expanded playback arms a scrubber wake");
    let remaining = deadline - rt.clock;
    assert!(
        (SCRUBBER_TICK_SECS - 1.5..=SCRUBBER_TICK_SECS).contains(&remaining),
        "expanded playback must keep the 15 s Rune scrubber cadence (remaining={remaining:.2}s)"
    );

    // Metadata-only updates do not introduce a faster repaint loop.
    let mut metadata_only = sample_track(PlaybackState::Playing);
    metadata_only.artwork_key = None;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(metadata_only), tx);
    });
    step_seconds(&mut rt, 0.2);
    let deadline = rt.wake_deadline().expect("scrubber wake remains armed");
    let remaining = deadline - rt.clock;
    assert!(
        remaining > SCRUBBER_TICK_SECS - 2.0,
        "metadata-only snapshots must not reintroduce a 1 Hz scrubber loop (remaining={remaining:.2}s)"
    );
}
