use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::platform::{OverlayInputMode, PlatformCommand, PlatformEvent};
use glance_ui::notch_shell::{
    KEY_NOTCH_CORE, KEY_NOTCH_SHOULDER_LEFT, KEY_NOTCH_SHOULDER_RIGHT, KEY_NOTCH_SILHOUETTE,
    NotchShellState, on_key, poll, view,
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

    // Compact pill total width = 320 pt centered in 680 pt canvas -> x = 180..500, h = 38.
    assert_rect_approx(sil_rect, [180.0, 0.0, 320.0, 38.0], 0.5);
    assert_rect_approx(left_rect, [180.0, 0.0, 6.0, 6.0], 0.5);
    assert_rect_approx(core_rect, [186.0, 0.0, 308.0, 38.0], 0.5);
    assert_rect_approx(right_rect, [494.0, 0.0, 6.0, 6.0], 0.5);

    assert_eq!(rt.hit_regions().len(), 1);
    assert_rect_approx(rt.hit_regions()[0], [180.0, 0.0, 500.0, 38.0], 0.5);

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
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys)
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
    assert_rect_approx(pill_rect, [180.0, 0.0, 320.0, 38.0], 0.5);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn waking_from_deep_dormant_via_drag_opens_shelf_and_escape_returns_to_warm_dormant() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(250),
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(1),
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

    // Pressing Escape collapses straight into WarmDormant (zero hit regions + DeepDormant armed).
    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);

    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.hit_regions().is_empty());
    assert!(rt.wake_deadline().is_some());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::EnterWarmDormant)
    );
}

#[test]
fn collapsing_mid_spring_into_warm_dormant_settles_immediately_with_no_residual_animation() {
    let config = NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),
    };
    let (mut rt, _) = make_runtime(config, NotchGeometry::macbook_pro_default());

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
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
        let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
    });
    let animating = rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        !animating,
        "collapsing into WarmDormant must settle all running spring tracks immediately"
    );
    assert!(rt.hit_regions().is_empty());
    let due = rt
        .wake_deadline()
        .expect("only the 60s DeepDormant one-shot wake should remain");
    assert!(
        due >= 59.5,
        "expected only the 60s DeepDormant deadline, got wake at {due:.3}s"
    );
}
