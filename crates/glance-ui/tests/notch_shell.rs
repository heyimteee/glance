use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::{
    DisplayFullscreenState, DisplayGeometry, NotchDimensions, NotchGeometry, Rect,
};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{OverlayInputMode, PlatformCommand, PlatformEvent};
use glance_ui::notch_shell::{
    KEY_NOTCH_CORE, KEY_NOTCH_DROP_READY_RIM, KEY_NOTCH_SHOULDER_LEFT, KEY_NOTCH_SHOULDER_RIGHT,
    KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn make_runtime(
    config: NotchConfig,
    geometry: NotchGeometry,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(config, geometry).with_command_sink(Arc::new(move |cmd| {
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

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    let dt = 1.0 / 120.0;
    for _ in 0..steps {
        rt.frame(dt);
    }
}

fn assert_rect_approx(actual: [f32; 4], expected: [f32; 4], eps: f32) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "rect mismatch at index {i}: actual={actual:?}, expected={expected:?}"
        );
    }
}

#[test]
fn warm_dormant_renders_zero_hit_regions_and_transitions_to_deep_dormant_on_timeout() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(2),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
    });
    rt.frame(1.0 / 120.0);

    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        rt.hit_regions().is_empty(),
        "WarmDormant must publish zero .hit() regions so Rune disables 120 Hz pointer polling"
    );
    assert!(
        rt.presented(KEY_NOTCH_SILHOUETTE).is_none(),
        "WarmDormant must not render an opaque notch silhouette"
    );
    assert!(
        rt.wake_deadline().is_some(),
        "WarmDormant must schedule a single one-shot DeepDormant wake"
    );
    {
        let log = commands.lock().expect("commands lock");
        assert!(log.contains(&PlatformCommand::EnterWarmDormant));
        assert!(log.contains(&PlatformCommand::SetOverlayInput(OverlayInputMode::None)));
        assert!(log.contains(&PlatformCommand::SetPassiveEdgeMonitor { enabled: true }));
    }

    // Advance past the 2s quiet timeout -> DeepDormant parks GPU, trims caches, and goes 100% idle.
    commands.lock().expect("commands lock").clear();
    step_seconds(&mut rt, 2.2);

    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert!(rt.hit_regions().is_empty());
    assert_eq!(
        rt.wake_deadline(),
        None,
        "DeepDormant must have zero pending wakes"
    );
    let log = commands.lock().expect("commands lock");
    assert!(log.contains(&PlatformCommand::ParkGpuSurface));
    assert!(log.contains(&PlatformCommand::TrimEphemeralCaches));
}

#[test]
fn compact_pill_lays_out_exact_concave_bounds_and_ignores_clicks_outside() {
    let (mut rt, commands) =
        make_runtime(NotchConfig::default(), NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(&mut rt, 0.5);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "settled CompactPill must schedule zero wakes"
    );

    let (sil_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("compact pill silhouette must be present");
    let (left_rect, _) = rt
        .presented(KEY_NOTCH_SHOULDER_LEFT)
        .expect("left concave shoulder must be present");
    let (core_rect, _) = rt
        .presented(KEY_NOTCH_CORE)
        .expect("compact pill core must be present");
    let (right_rect, _) = rt
        .presented(KEY_NOTCH_SHOULDER_RIGHT)
        .expect("right concave shoulder must be present");

    // Compact pill total width = 460 pt centered in 680 pt canvas -> x = 110..570, h = 38.
    assert_rect_approx(sil_rect, [110.0, 0.0, 460.0, 38.0], 0.5);
    assert_rect_approx(left_rect, [110.0, 0.0, 6.0, 6.0], 0.5);
    assert_rect_approx(core_rect, [116.0, 0.0, 448.0, 38.0], 0.5);
    assert_rect_approx(right_rect, [564.0, 0.0, 6.0, 6.0], 0.5);

    assert_eq!(rt.hit_regions().len(), 1);
    assert_rect_approx(rt.hit_regions()[0], [110.0, 0.0, 570.0, 38.0], 0.5);

    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "compact pill must never trigger offscreen blur passes"
    );

    commands.lock().expect("commands lock").clear();
    // Clicks outside the compact pill silhouette must pass through.
    for (x, y) in [(40.0, 18.0), (620.0, 18.0), (340.0, 120.0)] {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 120.0);
    }

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(commands.lock().expect("commands lock").is_empty());
}

#[test]
fn hovering_from_compact_pill_expands_on_springs_and_leaving_returns_cleanly() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(&mut rt, 0.5);
    commands.lock().expect("commands lock").clear();

    // Enter pill, then leave before the 200ms hover delay expires.
    rt.pointer_move(340.0, 19.0);
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.wake_deadline().is_some());

    step_seconds(&mut rt, 0.10);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);

    rt.pointer_move(40.0, 120.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.30);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);

    // Hover again and stay past 200ms -> expands smoothly via Rune springs.
    rt.pointer_move(340.0, 19.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.25);

    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys),
        "hover-expanding the notch is mouse-only"
    );

    let (mid_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("silhouette during spring");
    assert!(
        mid_rect[2] > 320.0 && mid_rect[2] <= 660.0,
        "expected spring animation width growth, got {mid_rect:?}"
    );

    step_seconds(&mut rt, 1.0);
    let (expanded_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("settled expanded silhouette");
    assert_rect_approx(expanded_rect, [20.0, 0.0, 640.0, 190.0], 0.5);
    assert_eq!(rt.hit_regions().len(), 1);
    assert_rect_approx(rt.hit_regions()[0], [20.0, 0.0, 660.0, 190.0], 0.5);
    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "expanded notch shell must never trigger offscreen blur passes"
    );

    // Leave expanded notch -> collapses cleanly back to CompactPill after 250ms grace delay.
    rt.pointer_move(10.0, 210.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.10);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    step_seconds(&mut rt, 0.30);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);

    step_seconds(&mut rt, 1.0);
    let (pill_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("re-collapsed compact pill silhouette");
    assert_rect_approx(pill_rect, [110.0, 0.0, 460.0, 38.0], 0.5);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn the_shelf_tab_requests_the_overlay_keys_and_collapse_releases_them() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(100),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());
    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    step_seconds(&mut rt, 1.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    commands.lock().expect("commands lock").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf), tx);
    });
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys),
        "the Shelf tab click must reach the native request_keys seam"
    );

    commands.lock().expect("commands lock").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
    });
    step_seconds(&mut rt, 0.30);
    assert_ne!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReleaseOverlayKeys),
        "leaving the Shelf must reach the native release_keys/resign seam"
    );
}

#[test]
fn waking_from_deep_dormant_via_drag_opens_shelf_and_escape_returns_to_warm_dormant() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(250),
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(1),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
    });
    step_seconds(&mut rt, 1.2);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    commands.lock().expect("commands lock").clear();

    // Passive drag entry wakes immediately onto Shelf.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::DragEnteredNotch, tx);
    });
    step_seconds(&mut rt, 0.8);

    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    assert!(rt.state.machine().drop().is_active());
    assert!(
        !rt.state.machine().drop().is_shelf_highlighted(),
        "entering the notch must not highlight the Shelf by itself"
    );
    assert!(
        rt.presented(KEY_NOTCH_DROP_READY_RIM).is_some(),
        "an active drag must show the neutral drop-ready rim"
    );
    let (expanded_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("expanded shelf silhouette");
    assert_rect_approx(expanded_rect, [20.0, 0.0, 640.0, 190.0], 0.5);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ShowOverlay)
    );

    // Pressing Escape begins a shrink first; the warm resize/hide is deferred until the
    // shell has landed in the closed notch shape.
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);

    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.hit_regions().is_empty());
    assert!(
        rt.presented(KEY_NOTCH_SILHOUETTE).is_some(),
        "the shell must stay visible while it shrinks into the notch"
    );
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::EnterWarmDormant),
        "collapse must defer the warm handoff until the shell lands"
    );

    step_seconds(&mut rt, 0.30);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    assert!(rt.wake_deadline().is_some());
    let log = commands.lock().expect("commands lock");
    assert!(log.contains(&PlatformCommand::ResizeOverlay {
        width: NotchDimensions::WARM_DORMANT_CANVAS_WIDTH,
        height: NotchDimensions::WARM_DORMANT_CANVAS_HEIGHT,
    }));
    assert!(log.contains(&PlatformCommand::EnterWarmDormant));
}

#[test]
fn collapsing_mid_spring_shrinks_the_shell_then_settles_into_warm_dormant() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(&mut rt, 0.3);

    // Start expansion spring and advance only 50 ms so the spring is actively animating.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    step_seconds(&mut rt, 0.05);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    // Clear live activity and collapse immediately while spring is still mid-flight.
    commands.lock().expect("commands lock").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    let animating = rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        animating,
        "collapse must animate the shell down before the overlay resizes or hides"
    );
    assert!(rt.hit_regions().is_empty());
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_some());
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::EnterWarmDormant)
    );

    // The single presentation wake lands the shrink; then WarmDormant's 60 s timer remains.
    step_seconds(&mut rt, 0.30);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::EnterWarmDormant)
    );
    let due = rt
        .wake_deadline()
        .expect("the short release and the 60s DeepDormant wake remain");
    assert!(
        due < 10.0,
        "the short GPU release must be the next warm wake, got {due:.3}s"
    );
    step_seconds(&mut rt, 3.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReleaseGpuSurface),
        "the short deadline must drop the device without entering DeepDormant"
    );
    let due = rt
        .wake_deadline()
        .expect("the 60s DeepDormant one-shot wake remains after the release");
    assert!(
        due >= 59.5,
        "expected only the 60s DeepDormant deadline, got wake at {due:.3}s"
    );
}

#[test]
fn multimonitor_switch_and_fullscreen_auto_hide_recalculate_bounds_stop_live_ticks_and_park_cleanly()
 {
    let macbook = DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 646.0,
        aux_top_right_width: 646.0,
        is_primary: true,
    };
    let studio = DisplayGeometry {
        uuid: "STUDIO-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    };

    let app_config = AppConfig {
        preferred_display_uuid: Some("MACBOOK-UUID".into()),
        auto_switch_display: true,
        fullscreen_auto_hide: FullscreenAutoHide::AnyApp,
        deep_dormant_secs: 2,
        ..AppConfig::default()
    };
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::from_app_config(app_config, NotchGeometry::fallback())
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

    // 1. Start on notched MacBook with active playing Spotify track.
    rt.update(|s, tx| {
        let _ = s.set_displays(vec![macbook.clone(), studio.clone()], tx);
        let _ = s.dispatch(
            PlatformEvent::MediaPlaybackUpdated(MediaTrack {
                provider: MediaProvider::Spotify,
                source_bundle_id: Some("com.spotify.client".into()),
                source_label: "Spotify".into(),
                track_id: "sp-ui-1".into(),
                title: "Midnight City".into(),
                artist: "M83".into(),
                album: "Hurry Up".into(),
                duration_secs: 240.0,
                position_secs: 30.0,
                position_timestamp_secs: 0.0,
                position_known: true,
                playback_rate: 1.0,
                playback_state: PlaybackState::Playing,
                shuffle: Some(false),
                repeat: Some(RepeatMode::Off),
                artwork_key: None,
            }),
            tx,
        );
    });
    step_seconds(&mut rt, 0.4);

    let (mac_sil, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("CompactPill silhouette on MacBook");
    assert_rect_approx(mac_sil, [110.0, 0.0, 460.0, 38.0], 0.5);

    // 2. Switch display to non-notched Studio Display (macbook disconnects) -> height recalculates to 25pt.
    commands.lock().expect("commands lock").clear();
    rt.update(|s, tx| {
        let _ = s.set_displays(vec![studio.clone()], tx);
    });
    step_seconds(&mut rt, 0.4);

    assert!(commands.lock().expect("commands lock").contains(
        &PlatformCommand::SetOverlayDisplay {
            display_id: Some(2)
        }
    ));
    let (studio_sil, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("CompactPill silhouette on Studio");
    assert_rect_approx(studio_sil, [110.0, 0.0, 460.0, 25.0], 0.5);

    // 3. Studio enters full-screen -> auto-hides to WarmDormant, strips hit regions & stops 12 Hz spectrum ticks.
    commands.lock().expect("commands lock").clear();
    rt.update(|s, tx| {
        let _ = s.dispatch(
            PlatformEvent::FullscreenStateChanged(vec![DisplayFullscreenState {
                display_uuid: "STUDIO-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.apple.Safari".into()],
            }]),
            tx,
        );
    });
    let animating = rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(!animating);
    assert!(rt.hit_regions().is_empty());
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    // Step past any previously queued 80 ms spectrum tick -> ONLY the 2 s DeepDormant wake remains.
    step_seconds(&mut rt, 0.15);
    let next_wake = rt.wake_deadline().expect("2s DeepDormant wake");
    assert!(
        next_wake > rt.clock + 1.5,
        "spectrum live ticks must stop while full-screen auto-hidden (next_wake={next_wake:.3}, now={:.3})",
        rt.clock
    );

    // 4. Advance past 2s quiet window -> parks Metal in DeepDormant with zero remaining wakes.
    step_seconds(&mut rt, 2.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(rt.wake_deadline(), None);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ParkGpuSurface)
    );

    // 5. Exit full-screen -> immediately restores CompactPill on Studio Display.
    rt.update(|s, tx| {
        let _ = s.dispatch(PlatformEvent::FullscreenStateChanged(Vec::new()), tx);
    });
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_some());
}

#[test]
fn switching_now_to_shelf_to_now_with_stationary_pointer_resyncs_hover_and_stays_expanded() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());
    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    step_seconds(&mut rt, 0.6);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);

    // Move onto Shelf and click it: emits RequestOverlayKeys; host makes the panel key.
    let (shelf_x, shelf_y) = rt.find("tab-shelf").expect("tab-shelf present");
    rt.pointer_move(shelf_x, shelf_y);
    rt.frame(1.0 / 60.0);
    commands.lock().expect("commands lock").clear();
    rt.pointer_down(shelf_x, shelf_y);
    rt.pointer_up(shelf_x, shelf_y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Shelf);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys)
    );
    rt.window_focus(true);
    rt.frame(1.0 / 60.0);

    // Move onto Now and click it: emits ReleaseOverlayKeys; host resigns the panel key.
    let (now_x, now_y) = rt.find("tab-home").expect("tab-home present");
    rt.pointer_move(now_x, now_y);
    rt.frame(1.0 / 60.0);
    commands.lock().expect("commands lock").clear();
    rt.pointer_down(now_x, now_y);
    rt.pointer_up(now_x, now_y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ReleaseOverlayKeys)
    );

    // Panel resigns key -> Rune cancels pointer/hover state and delivers on_window_focus(false).
    commands.lock().expect("commands lock").clear();
    rt.window_focus(false);
    rt.frame(1.0 / 60.0);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ResyncOverlayPointer),
        "resigning key on Now must request a native pointer resync while expanded"
    );

    // Host re-delivers the stationary live pointer position inside the expanded notch.
    rt.pointer_move(now_x, now_y);
    step_seconds(&mut rt, 1.0);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::ExpandedNotch,
        "keeping the cursor stationary on Now after Now -> Shelf -> Now must not collapse the notch"
    );
    assert_eq!(rt.state.machine().active_tab(), NotchTab::Home);

    // A single-frame fast flick directly outside the notch silhouette must still collapse cleanly
    // (proving Rune's hover_within was truly restored, not merely masked in NotchMachine).
    rt.pointer_move(2.0, 2.0);
    step_seconds(&mut rt, 0.5);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::WarmDormant,
        "moving straight outside the silhouette after resync must still collapse the notch"
    );
}

#[test]
fn resigning_key_while_pointer_is_outside_still_collapses_notch() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());
    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    step_seconds(&mut rt, 0.6);

    let (shelf_x, shelf_y) = rt.find("tab-shelf").expect("tab-shelf present");
    rt.pointer_move(shelf_x, shelf_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(shelf_x, shelf_y);
    rt.pointer_up(shelf_x, shelf_y);
    rt.frame(1.0 / 60.0);
    rt.window_focus(true);
    rt.frame(1.0 / 60.0);

    // Panel resigns key while the real cursor is outside the overlay: host resync sends no move,
    // so the normal leave_delay collapses the notch.
    commands.lock().expect("commands lock").clear();
    rt.window_focus(false);
    rt.frame(1.0 / 60.0);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ResyncOverlayPointer)
    );
    step_seconds(&mut rt, 0.5);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
}
