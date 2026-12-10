use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::media::{
    ARTWORK_MAX_DIM, MediaCommand, MediaIdentity, MediaProvider, MediaTrack, PlaybackState,
    RepeatMode, bound_rgba_and_extract_accent,
};
use glance_core::media_time::{
    CompactMediaGeometry, MediaTimeFrame, MediaTimeUpdate, NATIVE_MEDIA_TIME_TICK_SECS,
    media_time_text_width,
};
use glance_core::motion::REDUCED_MOTION_FEEDBACK_SECS;
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::music::{
    KEY_COMPACT_ART, KEY_COMPACT_ARTIST, KEY_COMPACT_DURATION, KEY_COMPACT_ELAPSED,
    KEY_COMPACT_SPECTRUM, KEY_COMPACT_TIME, KEY_COMPACT_TITLE, KEY_EXPANDED_ART,
    KEY_MUSIC_BTN_NEXT, KEY_MUSIC_BTN_PLAY_PAUSE, KEY_MUSIC_BTN_PREV, KEY_MUSIC_BTN_REPEAT,
    KEY_MUSIC_BTN_SHUFFLE, KEY_MUSIC_CARD, KEY_MUSIC_FALLBACK_ART, KEY_MUSIC_META_SUBTITLE,
    KEY_MUSIC_SEEK_BAR, KEY_MUSIC_SEEK_FILL, KEY_MUSIC_SOURCE_LABEL, PLAYER_CONTENT_WIDTH,
    SEEK_LABEL_WIDTH, SEEK_ROW_GAP, SEEK_TRACK_WIDTH,
};
use glance_ui::notch_shell::{KEY_NOTCH_CORE, NotchShellState, on_key, poll, view};
use rune::{Env, Runtime};

fn make_runtime() -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    make_runtime_inner(None)
}

type NativeLog = Arc<Mutex<Vec<MediaTimeUpdate>>>;

fn make_runtime_with_native(active: bool) -> (Runtime<NotchShellState>, NativeLog) {
    let log: NativeLog = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&log);
    let (rt, _commands) = make_runtime_inner(Some(Arc::new(move |update| {
        if let Ok(mut guard) = sink_log.lock() {
            guard.push(update);
        }
        active
    })));
    (rt, log)
}

fn make_runtime_inner(
    native_sink: Option<glance_core::media_time::MediaTimeSink>,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let mut state =
        NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            .with_command_sink(Arc::new(move |cmd| {
                if let Ok(mut guard) = sink_log.lock() {
                    guard.push(cmd);
                }
            }));
    if let Some(sink) = native_sink {
        state.set_native_media_time_sink(sink);
    }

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
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some("am-art-42".into()),
    }
}

fn sample_large_artwork() -> glance_core::media::DecodedArtwork {
    let rgba = [235u8, 45, 90, 255].repeat(256 * 256);
    bound_rgba_and_extract_accent(&rgba, 256, 256).expect("bound 256x256 RGBA artwork")
}

fn compact_updates(log: &NativeLog) -> Vec<(String, bool, bool)> {
    native_updates(log)
        .into_iter()
        .filter_map(|update| match update {
            MediaTimeUpdate::ShowCompact { frame, synth, .. } => {
                Some((frame.elapsed_text, synth.playing, synth.animate))
            }
            _ => None,
        })
        .collect()
}

fn last_compact_update(log: &NativeLog) -> Option<(String, bool, bool)> {
    compact_updates(log).last().cloned()
}

fn displayed_seconds(text: &str) -> u64 {
    let (minutes, seconds) = text.split_once(':').expect("m:ss label");
    minutes.parse::<u64>().expect("minutes") * 60 + seconds.parse::<u64>().expect("seconds")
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
fn compact_music_pill_renders_bounded_art_and_3bar_live_spectrum_inside_concave_bounds() {
    let (mut rt, _commands) = make_runtime();
    let art = sample_large_artwork();
    assert_eq!(art.width, ARTWORK_MAX_DIM);
    assert_eq!(art.height, ARTWORK_MAX_DIM);

    let track = sample_track(PlaybackState::Playing);
    let owner = MediaIdentity::from_track(&track);
    rt.update(move |state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        let _ = state.set_artwork(owner, art, tx);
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
        .expect("compact 3-bar spectrum");
    let (time_rect, _) = rt
        .presented(KEY_COMPACT_TIME)
        .expect("compact elapsed/duration");
    let (title_rect, _) = rt.presented(KEY_COMPACT_TITLE).expect("compact title");
    let (artist_rect, _) = rt.presented(KEY_COMPACT_ARTIST).expect("compact artist");
    assert_contained_in(art_rect, core_rect, KEY_COMPACT_ART);
    assert_contained_in(spec_rect, core_rect, KEY_COMPACT_SPECTRUM);
    assert_contained_in(time_rect, core_rect, KEY_COMPACT_TIME);

    // Mirrored compact row: synth on the left wing, then the metadata group on the right wing
    // with the cover on its left and the left-aligned title/artist to the right of the cover.
    let housing_left = core_rect[0] + (core_rect[2] - 202.0) * 0.5;
    let housing_right = housing_left + 202.0;
    let meta_right = core_rect[0] + core_rect[2] - 12.0;
    assert_eq!(spec_rect[0], core_rect[0] + 12.0);
    assert!(
        spec_rect[0] + spec_rect[2] <= housing_left,
        "compact spectrum must clear the left housing edge: {spec_rect:?}"
    );
    assert!(
        time_rect[0] > spec_rect[0] + spec_rect[2],
        "compact time must sit right of the spectrum: spectrum {spec_rect:?}, time {time_rect:?}"
    );
    assert!(
        (time_rect[0] + time_rect[2] - (housing_left - 12.0)).abs() <= 0.5,
        "compact time must end 12 pt before the housing: {time_rect:?}"
    );
    assert_eq!(art_rect, [housing_right + 8.0, 7.0, 24.0, 24.0]);
    assert!(
        art_rect[0] >= housing_right + 8.0 - 0.5,
        "compact art must clear the right housing edge with the 8 pt notch gap: {art_rect:?}"
    );
    assert!(spec_rect[0] + spec_rect[2] < art_rect[0]);
    let meta_left = art_rect[0] + art_rect[2] + 7.0;
    for (label, meta_rect) in [
        (KEY_COMPACT_TITLE, title_rect),
        (KEY_COMPACT_ARTIST, artist_rect),
    ] {
        assert!(
            (meta_rect[0] - meta_left).abs() <= 0.5,
            "{label} must start 7 pt right of the cover: {meta_rect:?}, art {art_rect:?}"
        );
        assert!(
            meta_rect[0] + meta_rect[2] <= meta_right + 0.5,
            "{label} must not overflow the inner padding: {meta_rect:?}"
        );
    }
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));

    // Confirm 3-bar GPU Live spectrum actually moves without view rebuilds.
    let before_bars: Vec<[f32; 4]> = (0..3)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("spectrum bar")
                .0
        })
        .collect();
    step_seconds(&mut rt, 0.25);
    let after_bars: Vec<[f32; 4]> = (0..3)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("spectrum bar")
                .0
        })
        .collect();
    assert_ne!(
        before_bars, after_bars,
        "live 3-bar spectrum heights must animate while playing"
    );
}

// REG-006: see docs/regressions.md
#[test]
fn compact_time_omits_duration_when_the_track_duration_is_unknown() {
    let (mut rt, _commands) = make_runtime();
    let mut track = sample_track(PlaybackState::Playing);
    track.duration_secs = 0.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
    });
    step_seconds(&mut rt, 0.5);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    let (time, _) = rt
        .presented(KEY_COMPACT_TIME)
        .expect("compact elapsed time");
    assert!(
        (time[2] - 30.0).abs() <= 0.5,
        "unknown duration must omit the slash and duration: {time:?}"
    );
    assert!(
        (time[0] + time[2] - 227.0).abs() <= 0.5,
        "elapsed-only time must still end 12 pt before the housing: {time:?}"
    );
}

// REG-T154-1: see docs/regressions.md
#[test]
fn native_compact_time_row_leaves_no_rune_node_visible() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.5);

    assert!(rt.state.native_compact_media_visible());
    assert!(rt.state.native_compact_media_active());
    assert_eq!(
        rt.state.music_visuals_compact_left_opacity(),
        0.0,
        "the native layer owns the compact left wing"
    );

    // Every Rune piece of the time row is invisible. The slash used to have no `live_opacity`,
    // so Rune kept drawing it at its own position while the native layer drew the digits.
    for key in [KEY_COMPACT_ELAPSED, KEY_COMPACT_DURATION] {
        let (_, opacity) = rt
            .presented(key)
            .unwrap_or_else(|| panic!("compact time node {key}"));
        assert_eq!(
            opacity, 0.0,
            "{key} must be hidden while native owns the row"
        );
    }
    let rune_slash = rt
        .elements()
        .into_iter()
        .find(|element| element.text.as_deref() == Some("/"))
        .expect("the Rune fallback still carries the slash node");
    assert_eq!(
        rune_slash.opacity, 0.0,
        "the Rune slash must be hidden while the native layer owns the row: {rune_slash:?}"
    );

    // The native frame owns the whole row, slash included.
    let compact = log
        .lock()
        .expect("native log")
        .iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::ShowCompact { geometry, .. } => Some(*geometry),
            _ => None,
        })
        .expect("compact native frame");
    assert!(
        compact.slash.is_some(),
        "the native layer must draw the slash it owns: {compact:?}"
    );
}

#[test]
fn expanded_music_player_renders_controls_and_dispatches_transport_without_collapsing() {
    let (mut rt, commands) = make_runtime();
    let art = sample_large_artwork();

    let track = sample_track(PlaybackState::Playing);
    let owner = MediaIdentity::from_track(&track);
    rt.update(move |state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        let _ = state.set_artwork(owner, art, tx);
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
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys),
        "media controls are mouse-only: a click must never take the keyboard"
    );
}

// REG-T181-1
#[test]
fn unknown_shuffle_and_repeat_controls_are_hidden_for_media_remote_tracks() {
    let (mut rt, _commands) = make_runtime();
    let mut unknown = sample_track(PlaybackState::Playing);
    unknown.provider = MediaProvider::MediaRemote;
    unknown.source_bundle_id = Some("net.imput.helium".into());
    unknown.source_label = "Helium".into();
    unknown.shuffle = None;
    unknown.repeat = None;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(unknown), tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);

    assert!(rt.state.machine().is_expanded());
    assert!(
        rt.presented(KEY_MUSIC_BTN_SHUFFLE).is_none(),
        "unknown shuffle must not render a dead control"
    );
    assert!(
        rt.presented(KEY_MUSIC_BTN_REPEAT).is_none(),
        "unknown repeat must not render a dead control"
    );
    for key in [
        KEY_MUSIC_BTN_PREV,
        KEY_MUSIC_BTN_PLAY_PAUSE,
        KEY_MUSIC_BTN_NEXT,
    ] {
        assert!(
            rt.presented(key).is_some(),
            "supported transport control {key} must stay presented"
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

    let track = sample_track(PlaybackState::Playing);
    let owner = MediaIdentity::from_track(&track);
    rt.update(move |state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        let _ = state.set_artwork(owner, art, tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "headless expanded playback has no native sink and therefore no repaint wake"
    );

    // Pause while expanded -> ZERO animation/seek timers re-arm once any previously queued
    // native wake passes!
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Paused)),
            tx,
        );
    });
    step_seconds(&mut rt, 1.2);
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

// REG-001: see docs/regressions.md
#[test]
fn compact_native_labels_tick_once_per_displayed_second_without_a_rune_burst() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.state.native_compact_media_visible());
    assert!(rt.state.native_compact_media_active());
    assert_eq!(
        rt.state.music_visuals_compact_left_opacity(),
        0.0,
        "the native layer owns the compact left wing, so Rune must not draw it"
    );
    let at_entry = compact_updates(&log).len();
    assert!(
        at_entry >= 1,
        "compact playback must hand the first native frame to the layer"
    );

    // The Rune fallback bars are frozen while the native synth owns the wing: no 30 Hz burst,
    // no per-frame `Live` writes.
    let bars_before: Vec<[f32; 4]> = (0..3)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("compact spectrum bar")
                .0
        })
        .collect();
    step_seconds(&mut rt, 2.6);
    let bars_after: Vec<[f32; 4]> = (0..3)
        .map(|i| {
            rt.presented(&format!("music-spectrum-bar-{i}"))
                .expect("compact spectrum bar")
                .0
        })
        .collect();
    assert_eq!(
        bars_before, bars_after,
        "the Rune left wing must stay still while the window server animates the native bars"
    );

    let updates = compact_updates(&log);
    let new_updates = &updates[at_entry..];
    assert!(
        new_updates.is_empty(),
        "a settled compact pill must not tick Rune; the native view rolls the label, got {}",
        new_updates.len()
    );
    assert_eq!(
        rt.state.next_media_time_deadline(),
        None,
        "the native view owns the compact label tick"
    );
}

#[test]
fn compact_native_paused_freezes_time_and_stops_the_synth() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);

    let mut paused = sample_track(PlaybackState::Paused);
    paused.position_secs = 92.0;
    paused.playback_rate = 0.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(paused), tx);
    });
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state.next_media_time_deadline(),
        None,
        "paused compact playback must arm no native wake"
    );
    let (frozen, playing, animate) = last_compact_update(&log).expect("paused native frame");
    assert_eq!(frozen, "1:32");
    assert!(!playing);
    assert!(
        !animate,
        "the synth must stop its window-server loop on pause"
    );
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 0.0);

    let count = compact_updates(&log).len();
    step_seconds(&mut rt, 2.0);
    assert_eq!(
        compact_updates(&log).len(),
        count,
        "a paused pill must not send label updates"
    );
    assert_eq!(
        last_compact_update(&log).expect("frozen frame").0,
        "1:32",
        "the paused value must stay frozen"
    );
    assert_eq!(rt.state.next_media_time_deadline(), None);

    // Resume replans from the frozen second and restarts the synth.
    let mut resumed = sample_track(PlaybackState::Playing);
    resumed.position_secs = 92.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(resumed), tx);
    });
    rt.frame(1.0 / 60.0);
    let (_, playing, animate) = last_compact_update(&log).expect("resumed frame");
    assert!(playing && animate);
    assert_eq!(rt.state.next_media_time_deadline(), None);
}

// REG-009: see docs/regressions.md
#[test]
fn compact_native_late_wake_shows_the_current_clock() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.5);
    assert!(rt.state.native_compact_media_active());
    let count = compact_updates(&log).len();

    // Simulate the app being busy/sleeping through four seconds, then a media update landing:
    // the shell must hand the native layer the current clock, not the stale one.
    rt.clock += 4.0;
    let mut late = sample_track(PlaybackState::Playing);
    late.position_secs = 51.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(late), tx);
    });
    rt.frame(1.0 / 60.0);
    let updates = compact_updates(&log);
    let (text, playing, animate) = updates
        .get(count)
        .cloned()
        .expect("the media update must deliver a fresh frame");
    assert!(playing && animate);
    assert!(
        displayed_seconds(&text) >= 50,
        "a late update must show the current clock (0:50+), not the missed 0:47: {text}"
    );
    assert_eq!(rt.state.next_media_time_deadline(), None);
}

#[test]
fn compact_native_double_speed_ticks_twice_per_second() {
    let (mut rt, log) = make_runtime_with_native(true);
    let mut fast = sample_track(PlaybackState::Playing);
    fast.playback_rate = 2.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(fast), tx);
    });
    step_seconds(&mut rt, 0.4);
    assert!(rt.state.native_compact_media_active());
    let at_entry = compact_updates(&log).len();

    step_seconds(&mut rt, 2.0);
    assert_eq!(
        compact_updates(&log).len(),
        at_entry,
        "2x playback is rolled by the native contents animation, not by Rune"
    );
    assert_eq!(rt.state.next_media_time_deadline(), None);
    let rate = native_updates(&log)
        .iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::ShowCompact { frame, .. } => Some(frame.playback_rate),
            _ => None,
        });
    assert_eq!(
        rate,
        Some(2.0),
        "the native layer must receive the playback rate for its digit cadence"
    );
}

// REG-009: see docs/regressions.md
#[test]
fn compact_native_synth_stays_static_under_reduce_motion() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.set_system_reduced_motion(true);
    rt.frame(1.0 / 60.0);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);

    let (_, playing, animate) = last_compact_update(&log).expect("reduced native frame");
    assert!(playing);
    assert!(
        !animate,
        "Reduce Motion must hand the layer static bars, never a loop"
    );
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 0.0);
    assert_eq!(
        rt.state.next_media_time_deadline(),
        None,
        "the labels tick natively under Reduce Motion; only the synth stops"
    );

    // Turning Reduce Motion off lets the next displayed second start the loop.
    rt.set_system_reduced_motion(false);
    rt.frame(1.0 / 60.0);
    step_seconds(&mut rt, 1.1);
    let (_, playing, animate) = last_compact_update(&log).expect("full-motion native frame");
    assert!(playing && animate);
}

// REG-131: see docs/regressions.md
#[test]
fn compact_native_layers_detach_on_expand_and_dormant_and_reattach_on_collapse() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);
    assert!(rt.state.native_compact_media_active());

    // Expand (REG-T185-1 crossfade): the native compact wing does not snap off on the
    // click. It stays at its steady frame while it fades out in place in sync with the
    // Rune compact wings (opacity carried on every `ShowCompact`), and detaches only
    // once the fade reaches 0 (the first 35% of the grow), before the expanded seek
    // row owns the native layer.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    assert!(
        rt.state.native_compact_media_active(),
        "the native compact wing must stay during the compact->expanded crossfade"
    );
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 0.0);
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::ShowCompact { opacity: 1.0, .. })
    ));
    // Step past the crossfade (fade ends ~0.13 s into the 0.36 s grow, plus priming):
    // the native compact wing has detached and the Rune fallback is restored.
    step_seconds(&mut rt, 0.4);
    assert!(
        !rt.state.native_compact_media_active(),
        "the native compact wing must detach once the crossfade reaches 0"
    );
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 1.0);
    step_seconds(&mut rt, 0.8);
    assert!(
        rt.state.native_media_time_active(),
        "expanded seek row owns it"
    );
    let expanded_compact_updates = compact_updates(&log).len();
    step_seconds(&mut rt, 1.2);
    assert_eq!(
        compact_updates(&log).len(),
        expanded_compact_updates,
        "an expanded notch must never tick the compact left wing"
    );
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Show { .. })
    ));

    // Collapse back into compact: the native left wing reattaches after the shrink lands.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    assert!(!rt.state.native_compact_media_active());
    step_seconds(&mut rt, 0.7);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.state.native_compact_media_active());
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 0.0);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::ShowCompact { .. })
    ));
    assert_eq!(rt.state.next_media_time_deadline(), None);

    // Dormant detaches everything and arms no timer.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    assert!(!rt.state.native_compact_media_active());
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 1.0);
    assert_eq!(
        rt.state.next_media_time_deadline(),
        None,
        "phase {:?} compact_visible={} presentation_visible={} clock {}",
        rt.state.machine().phase(),
        rt.state.native_compact_media_visible(),
        rt.state.presentation().is_visible(),
        rt.clock
    );
    // The wake scheduled just before the forced park fires once, finds no media-time
    // deadline and arms nothing; one second later the loop is empty and dormant never ticks.
    let dormant_compact_updates = compact_updates(&log).len();
    step_seconds(&mut rt, 1.0);
    assert_eq!(compact_updates(&log).len(), dormant_compact_updates);
    assert_eq!(rt.wake_deadline(), None);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));
}

#[test]
fn compact_native_sink_rejection_keeps_the_rune_left_wing_visible() {
    let (mut rt, log) = make_runtime_with_native(false);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.state.native_compact_media_visible());
    assert!(!rt.state.native_compact_media_active());
    assert_eq!(
        rt.state.music_visuals_compact_left_opacity(),
        1.0,
        "a rejected native install must leave the Rune left wing visible"
    );
    assert!(
        !compact_updates(&log).is_empty(),
        "the UI still runs the compact native install attempt"
    );
    assert!(
        rt.presented(KEY_COMPACT_SPECTRUM).is_some(),
        "the Rune 3-bar fallback stays laid out"
    );
    assert!(
        rt.presented(KEY_COMPACT_TIME).is_some(),
        "the Rune time cluster stays laid out"
    );
    assert_eq!(
        rt.state.next_media_time_deadline(),
        None,
        "a sink that accepted nothing must not arm a wake it cannot display"
    );
}

#[test]
fn compact_without_a_native_sink_keeps_the_kinetic_rune_burst() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });

    // Without a native layer the Rune fallback keeps its 1.8 s intro burst.
    step_seconds(&mut rt, 0.4);
    assert!(
        rt.wake_deadline().is_some(),
        "headless compact music must keep its Rune fallback burst"
    );
    step_seconds(&mut rt, 1.7);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "the Rune fallback settles to zero continuous wakes"
    );
    assert_eq!(rt.state.music_visuals_compact_left_opacity(), 1.0);
}

#[test]
fn reduce_motion_turned_on_mid_burst_shortens_the_running_spectrum_next_frame() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    step_seconds(&mut rt, 0.4);
    assert!(
        rt.wake_deadline().is_some(),
        "the full-motion 1.8 s burst must still be running"
    );

    rt.set_system_reduced_motion(true);
    // One frame records the preference in `view`; the next poll shortens the in-flight burst.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    step_seconds(&mut rt, 0.2);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "a mid-burst Reduce Motion change must not keep the 1.8 s kinetic burst alive"
    );
}

// REG-127: see docs/regressions.md
#[test]
fn reduce_motion_does_not_arm_the_full_spectrum_burst() {
    let (mut rt, _commands) = make_runtime();
    rt.set_system_reduced_motion(true);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.reduced_motion(),
        "view must record the system Reduce Motion preference"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);

    // The reduced spec is the short 0.12 s feedback burst, never the 1.8 s kinetic intro.
    let deadline = rt
        .wake_deadline()
        .expect("reduced feedback still schedules its short tick");
    let remaining = deadline - rt.clock;
    let feedback_secs = f64::from(REDUCED_MOTION_FEEDBACK_SECS);
    assert!(
        remaining <= feedback_secs + 0.05,
        "Reduce Motion must not arm the full 1.8 s spectrum burst, got {remaining:.3}s"
    );

    // Once the feedback window closes the pill settles with zero continuous wakes.
    step_seconds(&mut rt, 0.2);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "a reduced-motion spectrum must settle instead of ticking for 1.8 s"
    );

    // Changing playback under Reduce Motion also stays on the short feedback path.
    let mut next_track = sample_track(PlaybackState::Playing);
    next_track.track_id = "am-99".into();
    next_track.title = "Blinding Lights".into();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(next_track), tx);
    });
    rt.frame(1.0 / 60.0);
    let deadline = rt.wake_deadline().expect("reduced track change feedback");
    assert!(
        deadline - rt.clock <= feedback_secs + 0.05,
        "a reduced-motion track change must not re-arm the 1.8 s burst"
    );
    step_seconds(&mut rt, 0.2);
    assert_eq!(rt.wake_deadline(), None);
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
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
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
fn a_no_artist_browser_video_shows_its_source_instead_of_an_empty_line() {
    let (mut rt, log) = make_runtime_with_native(true);
    let video = MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: Some("com.google.Chrome".into()),
        source_label: "Google Chrome".into(),
        track_id: "sys:com.google.Chrome:Netflix|".into(),
        title: "Netflix".into(),
        artist: String::new(),
        album: String::new(),
        duration_secs: 8_683.966_958,
        position_secs: 1_470.18,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    };
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(video), tx);
    });
    step_seconds(&mut rt, 0.4);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(element_text(&rt, KEY_COMPACT_TITLE), "Netflix");
    assert_eq!(
        element_text(&rt, KEY_COMPACT_ARTIST),
        "Google Chrome",
        "a track without an artist must show its source, not an empty line"
    );
    let compact = native_updates(&log)
        .into_iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::ShowCompact { frame, .. } => Some(frame),
            _ => None,
        })
        .expect("compact native frame");
    assert_eq!(compact.elapsed_text, "24:30");
    assert_eq!(compact.duration_text, "2:24:43");

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.9);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(element_text(&rt, KEY_MUSIC_META_SUBTITLE), "Google Chrome");
    assert_eq!(element_text(&rt, KEY_MUSIC_SOURCE_LABEL), "Google Chrome");
    let (_, frame) = last_native_show(&log).expect("expanded native frame");
    assert_eq!(frame.elapsed_text, "24:31");
    assert!(frame.duration_known);
    assert_eq!(frame.duration_text, "2:24:43");
}

#[test]
fn a_live_stream_without_a_duration_never_shows_a_fabricated_zero() {
    let (mut rt, log) = make_runtime_with_native(true);
    let mut live = sample_track(PlaybackState::Playing);
    live.track_id = "twitch-live".into();
    live.title = "Live from the studio".into();
    live.duration_secs = 0.0;
    live.position_secs = 1_470.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(live), tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.9);

    let (_, frame) = last_native_show(&log).expect("expanded native frame");
    assert!(
        !frame.duration_known,
        "a live stream has no duration; the frame must report it unknown"
    );
    assert_eq!(
        frame.duration_text,
        glance_core::media_time::UNKNOWN_MEDIA_TIME_TEXT,
        "a live stream has no duration; the seek row must not read 0:00"
    );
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
    let (fallback, _) = rt
        .presented(KEY_MUSIC_FALLBACK_ART)
        .expect("a track without artwork must show the generated fallback cover");
    assert_eq!(
        fallback,
        [449.0, 7.0, 24.0, 24.0],
        "the generated compact fallback cover must sit outside the 202 pt notch with an 8 pt gap"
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
    let track = sample_track(PlaybackState::Playing);
    let owner = MediaIdentity::from_track(&track);
    rt.update(move |state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
        let _ = state.set_artwork(owner, art, tx);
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

fn native_updates(log: &NativeLog) -> Vec<MediaTimeUpdate> {
    log.lock().expect("native log").clone()
}

fn last_native_show(
    log: &NativeLog,
) -> Option<(
    glance_core::media_time::MediaTimeGeometry,
    glance_core::media_time::MediaTimeFrame,
)> {
    native_updates(log)
        .into_iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::Show {
                geometry, frame, ..
            } => Some((geometry, frame)),
            MediaTimeUpdate::ShowCompact { .. } | MediaTimeUpdate::Hide => None,
        })
}

fn native_show_count(log: &NativeLog) -> usize {
    native_updates(log)
        .iter()
        .filter(|update| matches!(update, MediaTimeUpdate::Show { .. }))
        .count()
}

// REG-010: see docs/regressions.md
#[test]
fn hour_long_track_grows_labels_and_shrinks_the_seek_track_without_overlap() {
    let (mut rt, log) = make_runtime_with_native(true);
    let mut track = sample_track(PlaybackState::Playing);
    track.duration_secs = 5_316.0;
    track.position_secs = 1_335.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track.clone()), tx);
    });
    step_seconds(&mut rt, 0.1);

    // Compact: 1:28:36 must fit both label boxes at the same font size, beside the bars.
    let compact = native_updates(&log)
        .into_iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::ShowCompact {
                style,
                geometry,
                frame,
                ..
            } => Some((style, geometry, frame)),
            _ => None,
        })
        .expect("compact native frame");
    assert_eq!(compact.2.duration_text, "1:28:36");
    assert!(
        compact.0.font_size >= 7.0 && compact.0.font_size <= 9.0,
        "compact font shrinks instead of clipping: {}",
        compact.0.font_size
    );
    let compact_required = media_time_text_width(&compact.2.duration_text, compact.0.font_size);
    assert!(
        compact.1.elapsed.width + 0.01 >= compact_required,
        "compact elapsed box {} must fit {compact_required}",
        compact.1.elapsed.width
    );
    let compact_duration = compact.1.duration.expect("compact duration box");
    assert!(
        compact_duration.width + 0.01 >= compact_required,
        "compact duration box {} must fit {compact_required}",
        compact_duration.width
    );
    assert!(
        compact.1.elapsed.x + compact.1.elapsed.width <= compact_duration.x,
        "compact labels must not overlap: {:?} / {:?}",
        compact.1.elapsed,
        compact_duration
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.9);
    let (geometry, frame) = last_native_show(&log).expect("expanded native frame");
    assert_eq!(frame.elapsed_text, "22:15");
    assert_eq!(frame.duration_text, "1:28:36");
    let label_width = geometry.elapsed.width;
    assert!(
        label_width >= media_time_text_width(&frame.duration_text, 9.5),
        "expanded label box {label_width} must fit 1:28:36"
    );
    assert!(
        (geometry.track.width - (PLAYER_CONTENT_WIDTH - 2.0 * label_width - 2.0 * SEEK_ROW_GAP))
            .abs()
            < 0.01,
        "the track gives up exactly the label growth: {:?}",
        geometry.track
    );
    assert!(
        geometry.elapsed.x + geometry.elapsed.width <= geometry.track.x + 0.01,
        "elapsed label overlaps the track: {:?} / {:?}",
        geometry.elapsed,
        geometry.track
    );
    assert!(
        geometry.track.x + geometry.track.width <= geometry.duration.x + 0.01,
        "track overlaps the duration label: {:?} / {:?}",
        geometry.track,
        geometry.duration
    );
    assert!(
        geometry.duration.x + geometry.duration.width
            <= geometry.scrubber.x + geometry.scrubber.width + 0.01,
        "duration label exits the player row"
    );

    // Ten hours turns the format into two-digit hours: 10:00:00 is the longest format in play.
    let mut ten_hours = track.clone();
    ten_hours.duration_secs = 36_000.0;
    ten_hours.position_secs = 35_999.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(ten_hours), tx);
    });
    step_seconds(&mut rt, 0.9);
    let (geometry, frame) = last_native_show(&log).expect("10 h native frame");
    assert_eq!(frame.duration_text, "10:00:00");
    assert!(
        geometry.elapsed.width >= media_time_text_width("10:00:00", 9.5),
        "10 h label box {} must fit 10:00:00",
        geometry.elapsed.width
    );
    assert!(geometry.elapsed.x + geometry.elapsed.width <= geometry.track.x + 0.01);
    assert!(
        geometry.duration.x + geometry.duration.width
            <= geometry.scrubber.x + geometry.scrubber.width + 0.01
    );
}

#[test]
fn expanded_playing_media_time_ticks_at_one_hz_without_a_rune_frame_timer() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        rt.state.native_media_time_active(),
        "an accepted native frame must own the elapsed/seek display"
    );
    assert_eq!(
        rt.state.music_visuals_opacity(),
        0.0,
        "Rune seek visuals hide behind the accepted native layer"
    );

    let (geometry, first) = last_native_show(&log).expect("first native frame");
    assert_eq!(first.elapsed_text, "0:46");
    // The native layer must follow the centered 270 pt player block, not the old full pane:
    // 15 pt gutter, 30 pt elapsed, 6 pt gap, 198 pt track, 6 pt gap, 30 pt duration.
    assert!((geometry.scrubber.x - 72.0).abs() < 0.01);
    assert!((geometry.scrubber.width - PLAYER_CONTENT_WIDTH).abs() < 0.01);
    assert!((geometry.track.x - 108.0).abs() < 0.01);
    assert!((geometry.track.width - SEEK_TRACK_WIDTH).abs() < 0.01);
    assert!((geometry.elapsed.width - SEEK_LABEL_WIDTH).abs() < 0.01);
    assert!((geometry.duration.x - 312.0).abs() < 0.01);
    assert!((geometry.duration.width - SEEK_LABEL_WIDTH).abs() < 0.01);

    // The next wake lands on the whole-second boundary, not 15 s later.
    let deadline = rt
        .wake_deadline()
        .expect("playing native layer arms one wake");
    let remaining = deadline - rt.clock;
    assert!(
        remaining > 0.0 && remaining <= NATIVE_MEDIA_TIME_TICK_SECS,
        "native cadence must be <= 1 Hz, remaining={remaining:.3}s"
    );

    let before = native_show_count(&log);
    step_seconds(&mut rt, 0.25);
    assert_eq!(
        native_show_count(&log),
        before + 1,
        "exactly one label transition at the 0:47 boundary"
    );
    let (_, second) = last_native_show(&log).expect("second native frame");
    assert_eq!(second.elapsed_text, "0:47");
    assert!(
        (second.elapsed_secs - 47.0).abs() < 0.25,
        "displayed elapsed must match real playback within 250 ms"
    );

    // Five more seconds produce five more transitions, never a 0:09 -> 0:12 jump.
    let before = native_show_count(&log);
    step_seconds(&mut rt, 5.0);
    let shows = native_show_count(&log) - before;
    assert!(
        (5..=6).contains(&shows),
        "five seconds of playback must update about five times, got {shows}"
    );
    let (_, latest) = last_native_show(&log).expect("latest native frame");
    let clock_elapsed = rt.state.machine().media().clock().elapsed_at(rt.clock);
    assert!(
        (latest.elapsed_secs - clock_elapsed).abs() < NATIVE_MEDIA_TIME_TICK_SECS,
        "native label follows the shared clock"
    );

    // Paused playback keeps the frozen frame visible and arms no native timer.
    rt.state
        .machine_mut()
        .media_mut()
        .set_pause_idle_grace(Duration::ZERO);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Paused)),
            tx,
        );
    });
    step_seconds(&mut rt, 1.2);
    let frozen = native_show_count(&log);
    step_seconds(&mut rt, 2.0);
    assert_eq!(native_show_count(&log), frozen);
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert_eq!(rt.wake_deadline(), None);
    assert!(rt.state.native_media_time_active());
}

#[test]
fn double_speed_native_clock_ticks_twice_per_second_without_skipping_a_label() {
    let (mut rt, log) = make_runtime_with_native(true);
    let mut fast = sample_track(PlaybackState::Playing);
    fast.playback_rate = 2.0;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(fast), tx);
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(rt.state.native_media_time_active());

    let before = native_updates(&log).len();
    step_seconds(&mut rt, 0.6);
    let shows_after_one_tick = native_updates(&log)[before..]
        .iter()
        .filter(|update| matches!(update, MediaTimeUpdate::Show { .. }))
        .count();
    assert!(
        shows_after_one_tick >= 1,
        "a 2x clock must update within half a wall second"
    );
    let deadline = rt
        .state
        .next_media_time_deadline()
        .expect("2x playing keeps a native tick armed");
    let remaining = deadline - rt.clock;
    assert!(
        remaining > 0.0 && remaining <= 0.6,
        "2x must re-arm about half a second ahead, got {remaining:.3}s"
    );

    // Over the next 1.2 wall seconds the label must advance one media second per tick, never
    // skip (the old 1 Hz cadence would show 0:47, 0:49, ...).
    let start = native_updates(&log).len();
    step_seconds(&mut rt, 1.2);
    let mut elapsed: Vec<f64> = native_updates(&log)[start..]
        .iter()
        .filter_map(|update| match update {
            MediaTimeUpdate::Show { frame, .. } => Some(frame.elapsed_secs),
            MediaTimeUpdate::ShowCompact { .. } | MediaTimeUpdate::Hide => None,
        })
        .collect();
    elapsed.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    assert!(
        elapsed.len() >= 2,
        "2x playback must change the native label at least twice per wall second: {elapsed:?}"
    );
    for pair in elapsed.windows(2) {
        assert!(
            (pair[1] - pair[0] - 1.0).abs() < 0.2,
            "2x native labels must not skip a media second: {elapsed:?}"
        );
    }
}

#[test]
fn native_layer_waits_for_the_grow_to_settle_then_hides_immediately_on_collapse() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });

    // First visible grow frame: the AppKit sibling would sit at the full expanded row, so it
    // must stay hidden; the shell-clipped Rune fallback owns the seek row.
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(!rt.state.native_media_time_visible());
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert_eq!(rt.state.music_visuals_opacity(), 1.0);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));

    // Still growing at 0.3 s: no native Show or 1 Hz wake.
    step_seconds(&mut rt, 0.30);
    assert!(!rt.state.native_media_time_visible());
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert!(
        native_updates(&log)
            .iter()
            .all(|update| !matches!(update, MediaTimeUpdate::Show { .. }))
    );

    // Past the grow settle: the native layer appears once, and the Rune fallback hides.
    step_seconds(&mut rt, 0.15);
    assert!(rt.state.native_media_time_visible());
    assert!(rt.state.native_media_time_active());
    assert!(rt.state.next_media_time_deadline().is_some());
    assert_eq!(rt.state.music_visuals_opacity(), 0.0);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Show { .. })
    ));

    // Collapse hides the sibling immediately, before the shell shrinks over the fallback.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert_eq!(rt.state.music_visuals_opacity(), 1.0);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));
}

// REG-131: see docs/regressions.md
#[test]
fn native_layer_hides_on_compact_tab_collapse_and_during_drag_then_resyncs() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);
    assert!(rt.state.native_media_time_active());
    let shown_progress = last_native_show(&log).expect("expanded frame").1.progress;
    assert!(shown_progress > 0.0);

    // Tab switch hides the layer immediately and disarms its wake.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
    });
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.music_visuals_opacity(), 1.0);
    assert_eq!(rt.state.next_media_time_deadline(), None);

    // Back to Home shows it again from the same clock.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Home), tx);
    });
    step_seconds(&mut rt, 0.1);
    assert!(rt.state.native_media_time_active());
    assert_eq!(rt.state.music_visuals_opacity(), 0.0);

    // Pointer down hides it; the 120 Hz Rune Live seek owns the drag.
    let (bar_rect, _) = rt.presented(KEY_MUSIC_SEEK_BAR).expect("seek bar");
    let start_x = bar_rect[0] + bar_rect[2] * 0.2;
    let target_x = bar_rect[0] + bar_rect[2] * 0.72;
    let mid_y = bar_rect[1] + bar_rect[3] * 0.5;
    rt.pointer_move(start_x, mid_y);
    rt.pointer_down(start_x, mid_y);
    rt.frame(1.0 / 60.0);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.music_visuals_opacity(), 1.0);

    // Release: the native layer comes back from the new clock position.
    rt.pointer_move(target_x, mid_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(target_x, mid_y);
    step_seconds(&mut rt, 0.1);
    assert!(rt.state.native_media_time_active());
    let (_, released) = last_native_show(&log).expect("resynced frame");
    assert!(
        (released.progress - 0.72).abs() < 0.1,
        "native progress must resync on release, got {:.3}",
        released.progress
    );

    // Collapsing returns to the compact pill, where the native left wing reattaches; Deep
    // Dormant then detaches every native layer and arms no timer.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    step_seconds(&mut rt, 0.5);
    assert!(!rt.state.native_media_time_active());
    assert!(rt.state.native_compact_media_active());
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::ShowCompact { .. })
    ));
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    step_seconds(&mut rt, 1.0);
    assert!(!rt.state.native_compact_media_active());
    assert_eq!(rt.state.next_media_time_deadline(), None);
    assert_eq!(rt.wake_deadline(), None);
    assert!(matches!(
        native_updates(&log).last(),
        Some(MediaTimeUpdate::Hide)
    ));
}

#[test]
fn seek_resyncs_native_labels_immediately_and_clamps_to_duration() {
    let (mut rt, log) = make_runtime_with_native(true);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 0.8);

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaTransport {
                command: MediaCommand::Seek {
                    position_secs: 120.0,
                },
                now_secs: tx.clock(),
            },
            tx,
        );
    });
    let (_, seeked) = last_native_show(&log).expect("seeked frame");
    assert_eq!(seeked.elapsed_text, "2:00");
    assert!((seeked.progress - 120.0 / 230.0).abs() < 1e-4);
    let due = rt
        .state
        .next_media_time_deadline()
        .expect("seek replans the next whole second");
    assert!((due - (rt.clock + 1.0)).abs() < 0.15);

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaTransport {
                command: MediaCommand::Seek {
                    position_secs: 9_000.0,
                },
                now_secs: tx.clock(),
            },
            tx,
        );
    });
    let (_, clamped) = last_native_show(&log).expect("clamped frame");
    assert_eq!(clamped.elapsed_text, "3:50");
    assert_eq!(clamped.progress, 1.0);
}

#[test]
fn without_a_native_sink_the_rune_seek_visuals_stay_visible_and_no_timer_runs() {
    let (mut rt, _commands) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::MediaPlaybackUpdated(sample_track(PlaybackState::Playing)),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::NotchClicked, tx);
    });
    step_seconds(&mut rt, 1.2);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(!rt.state.native_media_time_active());
    assert_eq!(rt.state.music_visuals_opacity(), 1.0);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "headless fallback must not re-introduce a Rune repaint loop"
    );
    let (fill_rect, _) = rt.presented(KEY_MUSIC_SEEK_FILL).expect("Rune seek fill");
    assert!(fill_rect[2] > 0.0, "Rune fallback fill remains drawn");
}

fn assert_compact_row_centred_on_spectrum(geometry: &CompactMediaGeometry) {
    let spectrum_centre = geometry.spectrum.y + geometry.spectrum.height * 0.5;
    let elapsed_centre = geometry.elapsed.y + geometry.elapsed.height * 0.5;
    assert!(
        (elapsed_centre - spectrum_centre).abs() <= 0.01,
        "elapsed centre {elapsed_centre} must equal the spectrum centre {spectrum_centre}: {geometry:?}"
    );
    for piece in geometry.slash.iter().chain(geometry.duration.iter()) {
        assert!(
            (piece.y + piece.height * 0.5 - spectrum_centre).abs() <= 0.01,
            "every time piece must share the spectrum centre: {geometry:?}"
        );
        assert_eq!(piece.height, geometry.elapsed.height);
    }
}

// REG-T154-3: see docs/regressions.md
#[test]
fn compact_time_geometry_ignores_rune_transient_y_and_centres_on_the_spectrum() {
    let (mut rt, _log) = make_runtime_with_native(false);
    let track = sample_track(PlaybackState::Playing);
    let mut geometry = None;
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track.clone()), tx);
        // Transient layout from Rune can report a bogus y on EITHER spectrum or time_cluster;
        // both must stay anchored to the compact pill's authoritative vertical centre.
        state.set_compact_spectrum_layout([128.0, 26.0, 11.5, 13.0], tx);
        state.set_compact_time_layout([227.0, 400.0, 40.0, 2.0], tx);
        let frame = MediaTimeFrame::at(&track, state.machine().media().clock(), 0.0);
        geometry = state.compact_media_geometry(&frame);
    });
    let geometry = geometry.expect("a laid-out spectrum and time cluster produce geometry");
    let expected_centre = rt.state.machine().dimensions().height * 0.5;
    assert!(
        (geometry.spectrum.y + geometry.spectrum.height * 0.5 - expected_centre).abs() <= 0.01,
        "spectrum must centre on the compact pill height ({expected_centre}): {geometry:?}"
    );
    assert_compact_row_centred_on_spectrum(&geometry);
}

// REG-T154-3: see docs/regressions.md
#[test]
fn compact_time_geometry_stays_centred_across_short_long_unknown_and_hour_long_tracks() {
    let (mut rt, log) = make_runtime_with_native(true);
    let cases = [
        (237.0_f64, 5.0_f64, "3:57"),
        (1_471.0, 1.0, "24:31"),
        (0.0, 1.0, ""),
        (9_296.0, 3_722.0, "2:34:56"),
    ];
    for (index, (duration, position, expected_duration)) in cases.into_iter().enumerate() {
        let mut track = sample_track(PlaybackState::Playing);
        track.track_id = format!("track-{index}");
        track.title = format!("Track {index}");
        track.duration_secs = duration;
        track.position_secs = position;
        track.position_known = true;
        rt.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track.clone()), tx);
        });
        step_seconds(&mut rt, 0.1);
        let updates = native_updates(&log);
        let Some((geometry, frame)) = updates.into_iter().rev().find_map(|update| match update {
            MediaTimeUpdate::ShowCompact {
                geometry, frame, ..
            } => Some((geometry, frame)),
            _ => None,
        }) else {
            panic!("case {index}: compact native frame");
        };
        assert_compact_row_centred_on_spectrum(&geometry);
        assert_eq!(
            frame.duration_known,
            duration > 0.0,
            "case {index}: duration text {expected_duration}"
        );
        if duration > 0.0 {
            assert_eq!(frame.duration_text, expected_duration);
        }
    }
}

#[test]
fn compact_pill_minimal_layout_keeps_only_the_bars_and_album_art_in_tight_wings() {
    let (mut rt, log) = make_runtime_with_native(true);
    let minimal = AppConfig {
        compact_pill_layout: CompactPillLayout::Minimal,
        ..AppConfig::default()
    };
    let track = sample_track(PlaybackState::Playing);
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ConfigUpdated(Box::new(minimal)), tx);
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
    });
    step_seconds(&mut rt, 0.5);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);

    let geometry = NotchGeometry::macbook_pro_default();
    let dims = NotchDimensions::compact_pill_for_layout(geometry, CompactPillLayout::Minimal);
    let (core_rect, _) = rt.presented(KEY_NOTCH_CORE).expect("compact core");
    assert!(
        (core_rect[2] - dims.core_width).abs() < 0.5,
        "minimal core width {} must be {}",
        core_rect[2],
        dims.core_width
    );
    assert!(core_rect[2] < NotchDimensions::compact_pill(geometry).core_width);

    // Left wing: the 3 bars only. Right wing: the album cover only.
    assert!(rt.presented(KEY_COMPACT_SPECTRUM).is_some());
    assert!(
        rt.presented(KEY_COMPACT_ART).is_some() || rt.presented(KEY_MUSIC_FALLBACK_ART).is_some(),
        "the right wing keeps an album cover"
    );
    for key in [
        KEY_COMPACT_TIME,
        KEY_COMPACT_ELAPSED,
        KEY_COMPACT_DURATION,
        KEY_COMPACT_TITLE,
        KEY_COMPACT_ARTIST,
    ] {
        assert!(
            rt.presented(key).is_none(),
            "{key} must not be rendered in the minimal pill"
        );
    }

    // The native update still animates the synth bars but owns no clock and arms no timer.
    let compact = native_updates(&log)
        .into_iter()
        .rev()
        .find_map(|update| match update {
            MediaTimeUpdate::ShowCompact {
                time_visible,
                synth,
                geometry,
                ..
            } => Some((time_visible, synth, geometry)),
            _ => None,
        })
        .expect("minimal compact native frame");
    assert!(!compact.0, "minimal pill hides the native clock");
    assert!(compact.1.animate, "minimal pill keeps the synth animation");
    assert_eq!(compact.2.duration, None);
    assert_eq!(compact.2.elapsed.width, 0.0);
}

#[test]
fn compact_pill_layout_none_never_presents_the_music_pill() {
    let (mut rt, log) = make_runtime_with_native(true);
    let none = AppConfig {
        compact_pill_layout: CompactPillLayout::None,
        ..AppConfig::default()
    };
    let track = sample_track(PlaybackState::Playing);
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ConfigUpdated(Box::new(none)), tx);
        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
    });
    step_seconds(&mut rt, 0.5);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.presented(KEY_NOTCH_CORE).is_none());
    assert!(rt.presented(KEY_COMPACT_SPECTRUM).is_none());
    assert!(
        !native_updates(&log)
            .iter()
            .any(|update| matches!(update, MediaTimeUpdate::ShowCompact { .. }))
    );
}
