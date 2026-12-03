//! Regression tests for #53: hovering grows the shell out of the notch.
//!
//! The overlay panel keeps one 680 pt wide canvas in every phase, so widening the shell
//! never changes the panel's screen-space origin. These tests run at the real dormant and
//! compact canvases, resize the runtime to the expanded canvas between the priming commit
//! and its retarget, and assert that the shell's screen-space centre stays fixed while it
//! grows. On v1.2.0 the same sequence recentres the panel and the shell springs sideways.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::notch_shell::{KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view};
use rune::{Env, Runtime};

/// Logical width of the reference MacBook Pro display. The panel is top-center aligned, so
/// its screen-space origin is `(SCREEN_WIDTH - canvas_width) / 2`.
const SCREEN_WIDTH: f32 = 1512.0;
const EPS: f32 = 0.6;

fn make_runtime(
    canvas: (f32, f32),
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::ZERO,
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        },
        NotchGeometry::macbook_pro_default(),
    )
    .with_command_sink(Arc::new(move |cmd| {
        if let Ok(mut guard) = sink_log.lock() {
            guard.push(cmd);
        }
    }));
    let mut rt = Runtime::new(state, view, canvas, Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, commands)
}

fn panel_origin_x(canvas_width: f32) -> f32 {
    (SCREEN_WIDTH - canvas_width) * 0.5
}

/// The presented shell rect in screen-space points.
fn shell_screen_rect(rt: &Runtime<NotchShellState>, canvas_width: f32) -> [f32; 4] {
    let (rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("the growing shell must stay present");
    [
        panel_origin_x(canvas_width) + rect[0],
        rect[1],
        rect[2],
        rect[3],
    ]
}

fn assert_centered_on_display(screen: [f32; 4], label: &str) {
    let centre = screen[0] + screen[2] * 0.5;
    assert!(
        (centre - SCREEN_WIDTH * 0.5).abs() <= EPS,
        "{label}: the shell slid sideways: screen rect={screen:?} centre={centre}"
    );
}

fn assert_grows_without_sliding(
    rt: &mut Runtime<NotchShellState>,
    expanded_canvas: (f32, f32),
    priming: [f32; 4],
) {
    let mut last = priming;
    let mut intermediate_seen = false;
    for frame in 0..120 {
        rt.frame(1.0 / 120.0);
        let screen = shell_screen_rect(rt, expanded_canvas.0);
        assert_centered_on_display(screen, &format!("grow frame {frame}"));
        assert!(
            screen[2] + 0.05 >= last[2] && screen[3] + 0.05 >= last[3],
            "the shell must only grow: prev={last:?} now={screen:?} frame={frame}"
        );
        if screen[2] > last[2] + 0.5 && screen[2] < 639.5 {
            intermediate_seen = true;
        }
        last = screen;
        if last[2] >= 639.5 && last[3] >= 189.5 {
            break;
        }
    }
    assert!(
        (last[2] - 640.0).abs() <= EPS && (last[3] - 190.0).abs() <= EPS,
        "the grow must finish on the expanded 640 x 190 shell: {last:?}"
    );
    assert!(
        intermediate_seen,
        "the shell must draw intermediate widths, not snap"
    );
}

// REG-020: see docs/regressions.md
#[test]
fn warm_dormant_hover_grows_from_the_notch_without_moving_the_panel_origin() {
    let warm = NotchDimensions::warm_dormant_canvas_size();
    let expanded = NotchDimensions::overlay_canvas_size();
    let (mut rt, _) = make_runtime(warm);

    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        rt.presented(KEY_NOTCH_SILHOUETTE).is_none(),
        "dormant is an empty transparent root"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    // The priming commit draws the closed notch in the still-dormant canvas.
    rt.frame(1.0 / 120.0);
    let priming = shell_screen_rect(&rt, warm.0);
    assert_centered_on_display(priming, "priming");
    assert!(
        (priming[2] - NotchDimensions::closed(NotchGeometry::macbook_pro_default()).total_width())
            .abs()
            <= EPS,
        "the priming frame must draw the closed notch: {priming:?}"
    );

    // The native panel is resized to the expanded canvas between the priming commit and the
    // retarget frame, exactly as `ResizeOverlay` does in the live app.
    let dormant_origin = panel_origin_x(warm.0);
    let expanded_origin = panel_origin_x(expanded.0);
    rt.set_viewport(expanded, 2.0);
    assert_grows_without_sliding(&mut rt, expanded, priming);
    assert!(
        (dormant_origin - expanded_origin).abs() <= f32::EPSILON,
        "the panel's horizontal origin must not move between dormant and expanded"
    );
}

// REG-020: see docs/regressions.md
#[test]
fn deep_dormant_hover_grows_from_the_notch_without_moving_the_panel_origin() {
    let warm = NotchDimensions::warm_dormant_canvas_size();
    let expanded = NotchDimensions::overlay_canvas_size();
    let (mut rt, _) = make_runtime(warm);
    rt.update(|state, tx| {
        state.start_dormant(tx);
    });
    rt.frame(1.0 / 120.0);

    // Let the 60 s quiet timeout park the GPU surface and hide the overlay.
    for _ in 0..(61.0 * 120.0) as usize {
        rt.frame(1.0 / 120.0);
    }
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    rt.frame(1.0 / 120.0);
    let priming = shell_screen_rect(&rt, warm.0);
    assert_centered_on_display(priming, "deep dormant priming");
    assert!(
        (priming[2] - NotchDimensions::closed(NotchGeometry::macbook_pro_default()).total_width())
            .abs()
            <= EPS,
        "the deep-dormant priming frame must draw the closed notch: {priming:?}"
    );

    let dormant_origin = panel_origin_x(warm.0);
    let expanded_origin = panel_origin_x(expanded.0);
    rt.set_viewport(expanded, 2.0);
    assert_grows_without_sliding(&mut rt, expanded, priming);
    assert!(
        (dormant_origin - expanded_origin).abs() <= f32::EPSILON,
        "the panel's horizontal origin must not move between deep dormant and expanded"
    );
}

// REG-020: see docs/regressions.md
#[test]
fn compact_music_hover_grows_from_the_notch_without_moving_the_panel_origin() {
    let warm = NotchDimensions::warm_dormant_canvas_size();
    let compact = NotchDimensions::compact_pill_canvas_size();
    let expanded = NotchDimensions::overlay_canvas_size();
    let (mut rt, _) = make_runtime(warm);

    // Music starts while dormant: the panel takes the compact canvas and shows the pill.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    rt.set_viewport(compact, 2.0);
    for _ in 0..72 {
        rt.frame(1.0 / 120.0);
    }
    let pill = shell_screen_rect(&rt, compact.0);
    assert_centered_on_display(pill, "compact pill");
    assert!(
        (pill[2] - 460.0).abs() <= EPS,
        "the compact pill keeps its 460 pt visual width: {pill:?}"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    // The priming commit still draws the compact pill in the compact canvas.
    rt.frame(1.0 / 120.0);
    let priming = shell_screen_rect(&rt, compact.0);
    assert_centered_on_display(priming, "compact priming");
    assert!(
        (priming[2] - 460.0).abs() <= EPS,
        "the compact priming frame must draw the 460 pt pill: {priming:?}"
    );

    let compact_origin = panel_origin_x(compact.0);
    let expanded_origin = panel_origin_x(expanded.0);
    rt.set_viewport(expanded, 2.0);
    assert_grows_without_sliding(&mut rt, expanded, priming);
    assert!(
        (compact_origin - expanded_origin).abs() <= f32::EPSILON,
        "the panel's horizontal origin must not move between compact and expanded"
    );
}
