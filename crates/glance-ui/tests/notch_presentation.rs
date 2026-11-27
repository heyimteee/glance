use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use rune::{Env, Runtime};

fn make_runtime() -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(
        NotchConfig {
            hover_delay: Duration::ZERO,
            leave_delay: Duration::ZERO,
            deep_dormant_timeout: Duration::from_secs(60),
        },
        NotchGeometry::macbook_pro_default(),
    )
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

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    for _ in 0..steps {
        rt.frame(1.0 / 120.0);
    }
}

fn rect_approx(actual: [f32; 4], expected: [f32; 4], eps: f32) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "rect mismatch at index {i}: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn expand_from_compact(rt: &mut Runtime<NotchShellState>) {
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(rt, 0.3);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });
}

#[test]
fn expansion_trace_keeps_the_previous_shape_then_grows_with_a_fixed_center_and_top() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);

    // First visible expanded frame: exactly the compact pill shape, centered in 680 x 220.
    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("first expanded frame must show the shell");
    rect_approx(first, [180.0, 0.0, 320.0, 38.0], 0.6);
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_none(),
        "expanded content must not mount before the shell is substantially open"
    );

    let mut last = first;
    let mut content_seen = false;
    let mut intermediate_seen = false;
    let mut animated = false;
    let mut frames = 0;
    while frames < 120 {
        animated |= rt.frame(1.0 / 120.0);
        let (rect, _) = rt
            .presented(KEY_NOTCH_SILHOUETTE)
            .expect("the shell must stay present while growing");
        assert!(
            rect[2] + 0.05 >= last[2],
            "width must grow monotonically: prev={last:?} now={rect:?} frame={frames}"
        );
        assert!(
            rect[3] + 0.05 >= last[3],
            "height must grow monotonically: prev={last:?} now={rect:?} frame={frames}"
        );
        assert!(
            (rect[0] + rect[2] * 0.5 - 340.0).abs() <= 0.6,
            "the shell center must stay fixed at x=340: {rect:?} frame={frames}"
        );
        assert!(
            (rect[1] - 0.0).abs() <= 0.01,
            "the shell must stay flush with the display top: {rect:?}"
        );
        if rect[2] > 320.5 && rect[2] < 639.5 && rect[3] > 38.5 && rect[3] < 189.5 {
            intermediate_seen = true;
        }
        if let Some((content, _)) = rt.presented(KEY_NOTCH_CONTENT) {
            content_seen = true;
            assert!(
                content[0] >= rect[0] - 0.6
                    && content[0] + content[2] <= rect[0] + rect[2] + 0.6
                    && content[1] + content[3] <= rect[1] + rect[3] + 0.6,
                "expanded content must stay inside the painted shell without a clip: \
                 content={content:?} shell={rect:?}"
            );
            assert!(
                rect[2] > 620.0,
                "content must not mount until the shell is substantially open: {rect:?}"
            );
        }
        last = rect;
        frames += 1;
        if rect[2] >= 639.5 && rect[3] >= 189.5 && content_seen {
            break;
        }
    }

    rect_approx(last, [20.0, 0.0, 640.0, 190.0], 0.6);
    assert!(content_seen, "expanded content must mount once open");
    assert!(
        intermediate_seen,
        "the grow must show intermediate widths/heights, not snap from 320x38 to 640x190"
    );
    assert!(
        animated,
        "the grow must run an animation across multiple frames"
    );
    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "the grow presentation must not allocate offscreen blur layers"
    );
}

#[test]
fn collapse_shrinks_in_place_before_resizing_or_hiding_the_overlay() {
    let (mut rt, commands) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.6);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    commands.lock().expect("commands lock").clear();
    let (content_before, _) = rt
        .presented(KEY_NOTCH_CONTENT)
        .expect("expanded Home content before collapse");
    rt.update(|state, tx| {
        // Stop live media while expanded so Escape shrinks all the way into the closed notch.
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 120.0);

    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_none(),
        "expanded content must not survive into the collapsing shell"
    );
    let (shrinking, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("collapse must keep the shell visible while it shrinks");
    assert!(
        shrinking[2] > 0.0,
        "the collapse frame still renders the shell"
    );
    assert!(
        rt.hit_regions().is_empty(),
        "a collapsing shell must not accept pointer input"
    );
    assert!(
        !commands.lock().expect("commands lock").iter().any(|cmd| {
            matches!(
                cmd,
                PlatformCommand::ResizeOverlay { width, .. } if *width < 680.0
            ) || matches!(cmd, PlatformCommand::EnterWarmDormant)
        }),
        "the overlay must not resize or hide before the shell has landed"
    );

    // Trace the whole shrink: if any exiting content frame is still presented, it must not
    // translate to the right relative to the canvas.
    for _ in 0..36 {
        rt.frame(1.0 / 120.0);
        if let Some((content, _)) = rt.presented(KEY_NOTCH_CONTENT) {
            assert!(
                content[0] <= content_before[0] + 0.6,
                "collapsing content must not slide right: before={content_before:?} now={content:?}"
            );
        }
    }

    // Within the collapse settle window the platform handoff runs exactly once.
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    let log = commands.lock().expect("commands lock");
    assert!(log.iter().any(|cmd| matches!(
        cmd,
        PlatformCommand::ResizeOverlay { width, height }
            if (*width, *height) == NotchDimensions::warm_dormant_canvas_size()
    )));
    assert!(log.contains(&PlatformCommand::EnterWarmDormant));
}

#[test]
fn reduced_motion_settles_on_the_expanded_shape_without_a_grow_trace() {
    let (mut rt, _) = make_runtime();
    rt.set_system_reduced_motion(true);
    expand_from_compact(&mut rt);

    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("reduced motion shows the shell immediately");
    rect_approx(first, [20.0, 0.0, 640.0, 190.0], 0.6);
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_some(),
        "reduced motion mounts the expanded content with the shell"
    );
    for _ in 0..10 {
        rt.frame(1.0 / 120.0);
        let (rect, _) = rt
            .presented(KEY_NOTCH_SILHOUETTE)
            .expect("reduced motion keeps the shell");
        rect_approx(rect, [20.0, 0.0, 640.0, 190.0], 0.6);
    }
}

#[test]
fn escape_dismissal_survives_shell_pruning_and_a_parked_cursor_rearm() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    step_seconds(&mut rt, 0.35);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);

    // The monitor re-arms with the cursor still parked where the notch was. Escape is a
    // deliberate dismissal, so no synthetic entry may reopen it until the pointer leaves.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: true,
            },
            tx,
        );
    });
    step_seconds(&mut rt, 0.3);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::WarmDormant,
        "Escape dismissal must survive the shell's hover-node prune"
    );
}

#[test]
fn a_parked_cursor_synthesizes_an_open_after_an_automatic_collapse() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    // A real hover first, so Rune tracks the pointer inside the open shell and later
    // prunes its hover node when the collapsing shell drops its hit region.
    rt.pointer_move(340.0, 95.0);
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);
    assert!(rt.state.machine().is_hovered());
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    rt.pointer_move(10.0, 210.0);
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);

    // The shell lands at 260 ms; arm the monitor at that instant, before the next commit
    // prunes the hover node, matching production's handoff order.
    step_seconds(&mut rt, 0.27);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: true,
            },
            tx,
        );
    });
    step_seconds(&mut rt, 0.3);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::ExpandedNotch,
        "a parked cursor must open after a non-deliberate collapse"
    );
}

#[test]
fn cold_warm_dormant_entrance_primes_the_closed_notch_before_growing() {
    let (mut rt, _) = make_runtime();
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });

    // The very first visible frame is the closed 214 x 38 notch, not the expanded shell.
    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("first visible frame");
    rect_approx(first, [233.0, 0.0, 214.0, 38.0], 0.6);
    assert!(rt.presented(KEY_NOTCH_CONTENT).is_none());

    step_seconds(&mut rt, 0.6);
    let (settled, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("settled expanded shell");
    rect_approx(settled, [20.0, 0.0, 640.0, 190.0], 0.6);
    assert!(rt.presented(KEY_NOTCH_CONTENT).is_some());
}

#[test]
fn deep_park_during_a_collapse_discards_the_deferred_warm_handoff() {
    let (mut rt, commands) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    commands.lock().expect("commands lock").clear();

    // A settings update parks Deep Dormant mid-shrink. The pending warm resize/enter must
    // be discarded, not replayed after the park.
    rt.update(|state, tx| {
        let config = NotchConfig {
            deep_dormant_timeout: Duration::ZERO,
            ..state.machine().config()
        };
        let _ = state.update_config(config, tx);
    });
    step_seconds(&mut rt, 0.3);

    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    let log = commands.lock().expect("commands lock");
    assert!(log.contains(&PlatformCommand::ParkGpuSurface));
    assert!(
        !log.contains(&PlatformCommand::EnterWarmDormant),
        "a parked overlay must not receive the stale warm handoff"
    );
}

#[test]
fn force_deep_dormant_during_a_collapse_discards_the_deferred_handoff() {
    let (mut rt, commands) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    commands.lock().expect("commands lock").clear();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    step_seconds(&mut rt, 0.4);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());

    let log = commands.lock().expect("commands lock");
    assert!(log.contains(&PlatformCommand::ParkGpuSurface));
    assert!(!log.contains(&PlatformCommand::EnterWarmDormant));
    assert!(!log.iter().any(|cmd| matches!(
        cmd,
        PlatformCommand::ResizeOverlay { width, .. } if *width < 680.0
    )));
}

#[test]
fn an_explicit_park_stays_parked_when_the_monitor_rearms_inside() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    step_seconds(&mut rt, 0.2);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: true,
            },
            tx,
        );
    });
    step_seconds(&mut rt, 0.5);
    assert_eq!(
        rt.state.machine().phase(),
        NotchPhase::DeepDormant,
        "ForceDeepDormant must not synthesize an open under a parked cursor"
    );
}
