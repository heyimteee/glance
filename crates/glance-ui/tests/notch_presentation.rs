use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::music::{KEY_COMPACT_META, KEY_COMPACT_SPECTRUM};
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_CORE, KEY_NOTCH_EXPANDED_BODY, KEY_NOTCH_SILHOUETTE,
    NotchShellState, on_key, poll, view,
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

            hover_wake_in_fullscreen: true,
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

fn element_rect(rt: &Runtime<NotchShellState>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key:?}"))
        .rect
}

fn visible_rect(rt: &Runtime<NotchShellState>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key:?}"))
        .visible
}

fn assert_contained(inner: [f32; 4], outer: [f32; 4], label: &str, eps: f32) {
    if inner[2] <= eps || inner[3] <= eps {
        // Fully clipped: nothing paints, so there is no spill to check.
        return;
    }
    assert!(
        inner[0] + eps >= outer[0]
            && inner[1] + eps >= outer[1]
            && inner[0] + inner[2] <= outer[0] + outer[2] + eps
            && inner[1] + inner[3] <= outer[1] + outer[3] + eps,
        "{label} {inner:?} must stay inside {outer:?}"
    );
}

fn assert_content_subtree_is_opaque_and_unblurred(rt: &Runtime<NotchShellState>, body_key: &str) {
    let elements = rt.elements();
    let body = elements
        .iter()
        .position(|el| el.key.as_deref() == Some(body_key))
        .unwrap_or_else(|| panic!("missing {body_key:?}"));
    // Rune can carry one very small whole-window opacity (the shell shows ~0.99 on its
    // first commits). Content must not add a second, node-level fade on top of it.
    let shell_opacity = elements
        .iter()
        .find(|el| el.key.as_deref() == Some(KEY_NOTCH_CORE))
        .map_or(1.0, |el| el.opacity);
    assert!(
        shell_opacity > 0.95,
        "the shell itself must be effectively opaque: {shell_opacity}"
    );
    for (index, el) in elements.iter().enumerate() {
        let mut is_content = index == body;
        let mut current = index;
        while !is_content {
            match elements[current].parent {
                Some(parent) if parent == body => is_content = true,
                Some(parent) => current = parent,
                None => break,
            }
        }
        if !is_content {
            continue;
        }
        assert!(
            (el.opacity - shell_opacity).abs() < 1e-6,
            "content must not fade through an offscreen opacity layer: {:?} \
             opacity={} shell={shell_opacity}",
            el.key,
            el.opacity
        );
        assert_eq!(
            el.blur, 0.0,
            "content must not allocate an offscreen blur layer: {:?}",
            el.key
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
fn expansion_trace_keeps_the_previous_shape_then_grows_with_content_on_the_first_frame() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);

    // First visible expanded frame: exactly the compact pill shape, centered in 680 x 220,
    // with the expanded body already mounted at its fixed target layout inside the shell clip.
    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("first expanded frame must show the shell");
    rect_approx(first, [110.0, 0.0, 460.0, 38.0], 0.6);
    let body_first = element_rect(&rt, KEY_NOTCH_EXPANDED_BODY);
    assert!(
        (body_first[0] - 39.0).abs() <= 0.6
            && (body_first[2] - 602.0).abs() <= 0.6
            && (body_first[3] - 190.0).abs() <= 0.6,
        "the first frame's body must be target-sized and centered: {body_first:?}"
    );
    let (content_first, _) = rt
        .presented(KEY_NOTCH_CONTENT)
        .expect("expanded content must be present on the first visible grow frame");
    // At the previous (closed) geometry only the top slice of the body is inside the core;
    // that slice is the header, not an empty shell. The player/calendar row is mounted but
    // clipped until the shell grows taller.
    let header_visible = visible_rect(&rt, KEY_NOTCH_EXPANDED_BODY);
    assert!(
        header_visible[3] > 0.0,
        "the first grow frame must paint part of the expanded body: {header_visible:?}"
    );
    assert_contained(
        header_visible,
        element_rect(&rt, KEY_NOTCH_CORE),
        "first-frame body",
        0.6,
    );
    assert_contained(
        visible_rect(&rt, KEY_NOTCH_CONTENT),
        element_rect(&rt, KEY_NOTCH_CORE),
        "first-frame content",
        0.6,
    );

    let body_before = body_first;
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
        // The fixed body is centered in the growing core and never reflows or shifts; only
        // the core's clip reveals more of it.
        let body = element_rect(&rt, KEY_NOTCH_EXPANDED_BODY);
        assert!(
            (body[0] - body_before[0]).abs() <= 0.05 && (body[2] - body_before[2]).abs() <= 0.05,
            "content body must stay put while the shell grows: before={body_before:?} now={body:?}"
        );
        let core = element_rect(&rt, KEY_NOTCH_CORE);
        let visible = visible_rect(&rt, KEY_NOTCH_CONTENT);
        assert_contained(visible, core, "growing content", 0.6);
        if let Some((content, _)) = rt.presented(KEY_NOTCH_CONTENT) {
            content_seen = true;
            assert!(
                (content[0] - content_first[0]).abs() < 0.6,
                "content must not slide sideways while growing: \
                 before={content_first:?} now={content:?}"
            );
        }
        assert_content_subtree_is_opaque_and_unblurred(&rt, KEY_NOTCH_EXPANDED_BODY);
        last = rect;
        frames += 1;
        if rect[2] >= 639.5 && rect[3] >= 189.5 && content_seen {
            break;
        }
    }

    rect_approx(last, [20.0, 0.0, 640.0, 190.0], 0.6);
    assert!(
        content_seen,
        "expanded content must stay present through the grow"
    );
    assert!(
        intermediate_seen,
        "the grow must show intermediate widths/heights, not snap from 320x38 to 640x190"
    );
    assert!(
        animated,
        "the grow must run an animation across multiple frames"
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
    let body_before = element_rect(&rt, KEY_NOTCH_EXPANDED_BODY);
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
        rt.presented(KEY_NOTCH_CONTENT).is_some(),
        "the expanded body stays in place while the shell shrinks over it"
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
        rt.elements()
            .iter()
            .find(|el| el.key.as_deref() == Some(KEY_NOTCH_EXPANDED_BODY))
            .is_some_and(|el| el.inert),
        "the kept body must be inert while collapsing"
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

    // Trace the whole shrink: content stays mounted at the same x, clipped to the shrinking
    // core, and never translates right relative to the canvas.
    for _ in 0..36 {
        rt.frame(1.0 / 120.0);
        if let Some((content, _)) = rt.presented(KEY_NOTCH_CONTENT) {
            assert!(
                (content[0] - content_before[0]).abs() <= 0.6,
                "collapsing content must stay put: before={content_before:?} now={content:?}"
            );
            let body = element_rect(&rt, KEY_NOTCH_EXPANDED_BODY);
            assert!(
                (body[0] - body_before[0]).abs() <= 0.6,
                "collapsing body must not slide right: before={body_before:?} now={body:?}"
            );
            assert_contained(
                visible_rect(&rt, KEY_NOTCH_CONTENT),
                element_rect(&rt, KEY_NOTCH_CORE),
                "collapsing content",
                0.6,
            );
        }
    }

    // Within the collapse settle window the platform handoff runs exactly once.
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_none(),
        "the body unmounts once the shell has landed"
    );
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

    assert!(
        rt.state.reduced_motion(),
        "view must record the system Reduce Motion preference for dispatch"
    );
    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("reduced motion shows the shell immediately");
    rect_approx(first, [20.0, 0.0, 640.0, 190.0], 0.6);
    assert!(
        rt.state.presentation().motion().is_reduced(),
        "the shell presentation must consume the reduced spec, not the full spring"
    );
    assert_eq!(
        rt.state.presentation().motion().content_mount_delay_secs,
        0.0,
        "Reduce Motion must not reintroduce a content gate"
    );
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

// REG-T125-1: see docs/regressions.md
#[test]
fn a_poll_before_the_first_render_never_retargets_the_shell_to_the_expanded_shape() {
    let (mut rt, _) = make_runtime();

    // The same entrance a hover timer takes: Warm Dormant -> explicit open.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });

    // A poll can run before Rune has rendered the priming commit: a resting wake polls alone,
    // then the frame it asked for is skipped while a cold surface is created, or an update
    // expands and the next frame's poll arrives before the commit. Two polls must not retarget
    // the shell past the frame that shows the closed notch.
    rt.update(|state, tx| {
        let now = tx.clock();
        let _ = poll(state, now, tx);
    });
    rt.update(|state, tx| {
        let now = tx.clock() + 1.0 / 120.0;
        let _ = poll(state, now, tx);
    });

    rt.frame(1.0 / 120.0);
    let (first, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("the priming frame must be the first visible frame");
    rect_approx(first, [233.0, 0.0, 214.0, 38.0], 0.6);

    // The grow that follows still animates through intermediate sizes instead of snapping.
    let mut last = first;
    let mut intermediate = false;
    for _ in 0..120 {
        rt.frame(1.0 / 120.0);
        let (rect, _) = rt
            .presented(KEY_NOTCH_SILHOUETTE)
            .expect("the shell stays present while growing");
        if rect[2] > 320.5 && rect[2] < 639.5 && rect[3] > 38.5 && rect[3] < 189.5 {
            intermediate = true;
        }
        last = rect;
        if rect[2] >= 639.5 && rect[3] >= 189.5 {
            break;
        }
    }
    assert!(
        intermediate,
        "the grow must show intermediate widths/heights, not snap from 214x38 to 640x190"
    );
    rect_approx(last, [20.0, 0.0, 640.0, 190.0], 0.6);
}

#[test]
fn reduced_motion_collapse_skips_the_260ms_hold() {
    let (mut rt, commands) = make_runtime();
    rt.set_system_reduced_motion(true);
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.6);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(rt.state.presentation().motion().is_reduced());
    assert_eq!(
        rt.state.presentation().motion().collapse_settle_secs,
        0.0,
        "Reduce Motion lands the collapse without the full-motion hold"
    );

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });

    // The first frame dispatches Escape and starts the collapse; the next poll advances the
    // reduced spec's zero settle and releases the deferred warm handoff. The full-motion path
    // would still be shrinking for 260 ms.
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(
        rt.presented(KEY_NOTCH_SILHOUETTE).is_none(),
        "the reduced collapse must not keep the shell visible for 260 ms"
    );
    let log = commands.lock().expect("commands lock");
    assert!(
        log.contains(&PlatformCommand::EnterWarmDormant),
        "the warm handoff must run on the first frame after a reduced collapse"
    );
    assert!(log.iter().any(|cmd| matches!(
        cmd,
        PlatformCommand::ResizeOverlay { width, height }
            if (*width, *height) == NotchDimensions::warm_dormant_canvas_size()
    )));
}

// REG-T139-2: see docs/regressions.md
#[test]
fn a_collapse_arms_the_passive_monitor_and_a_reentry_cancels_the_shrink() {
    let (mut rt, commands) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.6);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: false }, tx);
    });
    commands.lock().expect("commands lock").clear();
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);

    // The collapsing shell publishes no hit region, so the passive monitor is the only pointer
    // source during the shrink. It must be armed now, not after the 260 ms settle, or a cursor
    // that leaves and returns during the collapse is never heard and the hover is dropped.
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::SetPassiveEdgeMonitor { enabled: true }),
        "the passive monitor must be armed when the collapse starts"
    );

    // A real entry during the collapse cancels it: the shell retargets the grow from wherever
    // it is shrinking and the deferred warm handoff is discarded.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    step_seconds(&mut rt, 0.5);
    assert!(
        rt.presented(KEY_NOTCH_SILHOUETTE).is_some(),
        "the cancelled collapse must leave the expanded shell visible"
    );
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::EnterWarmDormant),
        "a collapse cancelled by a re-entry must not hand off to warm dormant"
    );
}

#[test]
fn escape_dismissal_survives_shell_pruning_and_a_parked_cursor_rearm() {
    let (mut rt, _) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);

    // Model the parked cursor: Escape only fences a dismissal when the machine knows the
    // pointer was on the notch (#84).
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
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

// REG-025: see docs/regressions.md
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
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_some(),
        "the body is mounted and clipped to the closed shell on the first visible frame"
    );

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
fn direct_park_commits_an_empty_shell_before_releasing_the_surface() {
    let (mut rt, commands) = make_runtime();
    expand_from_compact(&mut rt);
    step_seconds(&mut rt, 0.4);
    commands.lock().expect("commands lock").clear();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    rt.frame(1.0 / 120.0);

    // The body unmounts on the first committed frame, but the surface is held until the
    // empty shell has committed, so the runtime at rest never keeps the expanded content tree.
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert!(rt.presented(KEY_NOTCH_EXPANDED_BODY).is_none());
    assert!(
        !commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ParkGpuSurface),
        "the surface must wait for the settled empty shell"
    );

    step_seconds(&mut rt, 0.1);
    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::ParkGpuSurface),
        "the park must run once the empty shell has settled"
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

    // Model the parked cursor: an explicit park only fences when the machine knows the
    // pointer was on the notch (#84).
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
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

// REG-T185-1: see docs/regressions.md
#[test]
fn compact_wings_stay_at_their_steady_rect_while_fading_out_on_hover_expand() {
    let (mut rt, _) = make_runtime();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(&mut rt, 0.3);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    let meta_steady = element_rect(&rt, KEY_COMPACT_META);
    let spectrum_steady = element_rect(&rt, KEY_COMPACT_SPECTRUM);

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });

    // Sample the whole grow: whenever the compact wings are presented, their rects must be
    // identical to steady state (zero horizontal slide) while they fade in place.
    let mut saw_fading_compact = false;
    for _ in 0..120 {
        rt.frame(1.0 / 120.0);
        if let Some((meta, _)) = rt.presented(KEY_COMPACT_META) {
            saw_fading_compact = true;
            rect_approx(meta, meta_steady, 0.6);
            rect_approx(
                element_rect(&rt, KEY_COMPACT_SPECTRUM),
                spectrum_steady,
                0.6,
            );
        }
    }
    assert!(
        saw_fading_compact,
        "the compact wings must stay presented, fading in place, during the grow"
    );
    assert!(
        rt.presented(KEY_COMPACT_META).is_none(),
        "the compact wings must be gone once the notch has expanded"
    );
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_some(),
        "the expanded content must be present once settled"
    );
}
