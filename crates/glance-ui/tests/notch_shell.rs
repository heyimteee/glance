use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::NotchConfig;
use glance_core::platform::PlatformCommand;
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
fn closed_concave_notch_lays_out_exact_silhouette_and_ignores_clicks_outside() {
    let (mut rt, commands) =
        make_runtime(NotchConfig::default(), NotchGeometry::macbook_pro_default());

    assert!(!rt.state.machine().is_expanded());
    assert_eq!(
        rt.wake_deadline(),
        None,
        "idle notch must schedule zero wakes"
    );

    let (sil_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("notch silhouette must be present");
    let (left_rect, _) = rt
        .presented(KEY_NOTCH_SHOULDER_LEFT)
        .expect("left concave shoulder must be present");
    let (core_rect, _) = rt
        .presented(KEY_NOTCH_CORE)
        .expect("notch core must be present");
    let (right_rect, _) = rt
        .presented(KEY_NOTCH_SHOULDER_RIGHT)
        .expect("right concave shoulder must be present");

    assert_rect_approx(sil_rect, [233.0, 0.0, 214.0, 38.0], 0.5);
    assert_rect_approx(left_rect, [233.0, 0.0, 6.0, 6.0], 0.5);
    assert_rect_approx(core_rect, [239.0, 0.0, 202.0, 38.0], 0.5);
    assert_rect_approx(right_rect, [441.0, 0.0, 6.0, 6.0], 0.5);

    // Exactly one native OverlayInput::Regions hit rect ([x_min, y_min, x_max, y_max])
    // matching the closed silhouette (233..447 x 0..38), leaving the menu bar flanks and
    // desktop below 100% click-through.
    assert_eq!(rt.hit_regions().len(), 1);
    assert_rect_approx(rt.hit_regions()[0], [233.0, 0.0, 447.0, 38.0], 0.5);

    // Zero offscreen blur passes anywhere in the element tree.
    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "notch shell must never trigger offscreen blur passes"
    );

    // Clicks outside the closed notch silhouette (menu bar flanks & below) must not open it.
    for (x, y) in [(40.0, 18.0), (620.0, 18.0), (340.0, 120.0)] {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 120.0);
    }

    assert!(!rt.state.machine().is_expanded());
    assert!(commands.lock().expect("commands lock").is_empty());
}

#[test]
fn hovering_respects_delay_cancels_on_early_leave_and_animates_smoothly_on_springs() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    // Enter notch, then leave before the 200ms hover delay expires.
    rt.pointer_move(340.0, 19.0);
    rt.frame(1.0 / 120.0);
    assert!(!rt.state.machine().is_expanded());
    assert!(
        rt.wake_deadline().is_some(),
        "hover delay must schedule a single wake deadline"
    );

    step_seconds(&mut rt, 0.10);
    assert!(!rt.state.machine().is_expanded());

    rt.pointer_move(40.0, 120.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.30);
    assert!(
        !rt.state.machine().is_expanded(),
        "leaving early must cancel delayed hover expansion"
    );

    // Hover again and stay past 200ms -> expands smoothly via Rune springs.
    rt.pointer_move(340.0, 19.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.25);

    assert!(rt.state.machine().is_expanded());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys)
    );

    // Mid-spring width should be strictly between closed (214) and expanded (640) right after trigger,
    // then settle cleanly at 640x190.
    let (mid_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("silhouette during spring");
    assert!(
        mid_rect[2] > 214.0 && mid_rect[2] <= 660.0,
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

    // Leave expanded notch -> collapses cleanly after 250ms grace delay and settles to closed bounds.
    rt.pointer_move(10.0, 210.0);
    rt.frame(1.0 / 120.0);
    step_seconds(&mut rt, 0.10);
    assert!(
        rt.state.machine().is_expanded(),
        "grace delay must keep notch open briefly on exit"
    );

    step_seconds(&mut rt, 0.30);
    assert!(!rt.state.machine().is_expanded());

    step_seconds(&mut rt, 1.0);
    let (closed_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("re-closed silhouette");
    assert_rect_approx(closed_rect, [233.0, 0.0, 214.0, 38.0], 0.5);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "settled closed notch must be idle"
    );
}

#[test]
fn clicking_expands_immediately_and_escape_collapses_cleanly() {
    let (mut rt, commands) =
        make_runtime(NotchConfig::default(), NotchGeometry::macbook_pro_default());

    // Primary click inside closed notch expands immediately without waiting for hover delay.
    rt.pointer_move(340.0, 19.0);
    rt.pointer_down(340.0, 19.0);
    rt.pointer_up(340.0, 19.0);
    rt.frame(1.0 / 120.0);

    assert!(rt.state.machine().is_expanded());
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::RequestOverlayKeys)
    );

    step_seconds(&mut rt, 1.0);
    let (expanded_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("expanded silhouette");
    assert_rect_approx(expanded_rect, [20.0, 0.0, 640.0, 190.0], 0.5);

    // Escape collapses immediately even while pointer remains over the notch.
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 120.0);

    assert!(!rt.state.machine().is_expanded());
    step_seconds(&mut rt, 1.0);
    let (closed_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("closed silhouette after Escape");
    assert_rect_approx(closed_rect, [233.0, 0.0, 214.0, 38.0], 0.5);
}
