//! Ticket #31: prewarm on wake-band entry and the bounded wake trace.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_core::wake::WakeStage;
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use rune::{Env, Runtime};

fn make_runtime(
    config: NotchConfig,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(config, NotchGeometry::macbook_pro_default())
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

fn step(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    for _ in 0..(seconds * 120.0).ceil() as usize {
        rt.frame(1.0 / 120.0);
    }
}

fn enter_deep(rt: &mut Runtime<NotchShellState>) {
    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
}

#[test]
fn entering_deep_dormant_warms_the_surface_during_the_hover_delay_without_content() {
    let (mut rt, commands) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::ZERO,

        hover_wake_in_fullscreen: true,
    });
    enter_deep(&mut rt);
    commands.lock().expect("commands").clear();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });

    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    assert!(rt.state.machine().has_prewarmed_surface());
    let log = commands.lock().expect("commands");
    assert!(
        log.contains(&PlatformCommand::PrewarmOverlay),
        "wake-band entry must ask for a warm surface before the hover delay expires"
    );
    assert!(
        !log.contains(&PlatformCommand::ShowOverlay),
        "prewarm must not reveal the notch"
    );
    assert!(!log.contains(&PlatformCommand::ParkGpuSurface));
    drop(log);

    rt.frame(1.0 / 120.0);
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    assert!(rt.presented(KEY_NOTCH_CONTENT).is_none());
    assert!(rt.wake_deadline().is_some(), "only the hover-delay wake");

    // Leaving before the delay releases the warm surface and leaves no wake behind.
    commands.lock().expect("commands").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
    });
    assert!(!rt.state.machine().has_prewarmed_surface());
    assert!(
        commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::ReleaseGpuSurface),
        "a cancelled prewarm must release the surface"
    );
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    step(&mut rt, 0.3);
    assert!(!rt.state.machine().has_pending_timers());
    assert_eq!(
        rt.wake_deadline(),
        None,
        "cancelled prewarm must leave zero idle wakes"
    );
}

// REG-116: see docs/regressions.md
#[test]
fn a_deep_wake_shows_content_on_the_first_visible_frame_and_traces_every_stage() {
    let (mut rt, commands) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::ZERO,

        hover_wake_in_fullscreen: true,
    });
    enter_deep(&mut rt);
    commands.lock().expect("commands").clear();

    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    rt.update(|state, tx| {
        state.note_overlay_surface_ready(tx.clock());
    });

    // Walk frame by frame to the first visible grow frame.
    let mut first_grow = None;
    for frame in 0..120 {
        rt.frame(1.0 / 120.0);
        if rt.presented(KEY_NOTCH_SILHOUETTE).is_some() {
            first_grow = Some(frame);
            break;
        }
    }
    let first_grow = first_grow.expect("the notch must open after the hover delay");
    assert!(
        rt.presented(KEY_NOTCH_CONTENT).is_some(),
        "expanded content must mount on the first visible grow frame (frame {first_grow})"
    );
    assert!(
        !rt.state.machine().has_prewarmed_surface(),
        "the expand consumes the prewarmed surface"
    );

    let during_grow = rt.state.wake_trace().latest().copied().expect("wake");
    assert_eq!(during_grow.origin, NotchPhase::DeepDormant);
    assert!(during_grow.prewarm_at.is_some(), "prewarm timestamp");
    assert!(during_grow.surface_at.is_some(), "surface timestamp");
    assert!(
        during_grow.first_frame_at.is_some(),
        "first frame timestamp"
    );
    assert!(during_grow.content_at.is_some(), "content timestamp");
    assert!(during_grow.settled_at.is_none());

    step(&mut rt, 0.6);
    let settled = rt.state.wake_trace().latest().copied().expect("wake");
    assert!(settled.settled_at.is_some(), "settled timestamp");
    assert!(
        settled.enter_to_content_secs().expect("content latency") < 0.25,
        "content must arrive within the hover delay plus a frame, got {settled:?}"
    );
    assert!(
        settled.prewarm_lead_secs().is_some_and(|lead| lead >= 0.0),
        "prewarm must precede the first frame"
    );
    assert!(
        commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::ShowOverlay)
    );
    assert!(
        settled
            .enter_to_settled_secs()
            .is_some_and(|secs| secs <= 0.65),
        "the settle stage is recorded once the grow spring lands: {settled:?}"
    );
}

#[test]
fn a_parked_cursor_wake_prewarms_during_the_synthetic_debounce_even_at_zero_hover_delay() {
    let (mut rt, commands) = make_runtime(NotchConfig {
        hover_delay: Duration::ZERO,
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::ZERO,

        hover_wake_in_fullscreen: true,
    });
    enter_deep(&mut rt);
    commands.lock().expect("commands").clear();

    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: true,
            },
            tx,
        );
    });
    assert!(
        commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::PrewarmOverlay),
        "a parked cursor gets a warm surface during the 120 ms synthetic debounce"
    );
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);

    step(&mut rt, 0.2);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(rt.presented(KEY_NOTCH_CONTENT).is_some());

    // A fresh parked-cursor wake that is re-armed outside the band releases its prewarm.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ForceDeepDormant, tx);
    });
    assert_eq!(rt.state.machine().phase(), NotchPhase::DeepDormant);
    // The direct park holds the hide for the closed-shell settle frames first.
    rt.frame(1.0 / 120.0);
    rt.frame(1.0 / 120.0);
    // A deliberate park suppresses synthetic entries until a real leave clears it.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
    });
    commands.lock().expect("commands").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: true,
            },
            tx,
        );
    });
    assert!(rt.state.machine().has_prewarmed_surface());
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::PointerWakeArmed {
                pointer_inside: false,
            },
            tx,
        );
    });
    assert!(!rt.state.machine().has_prewarmed_surface());
    assert!(
        commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::ReleaseGpuSurface)
    );
}

#[test]
fn warm_dormant_and_compact_pill_do_not_request_a_prewarm_surface() {
    let (mut warm, warm_commands) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    });
    warm.update(|state, tx| {
        let _ = state.start_dormant(tx);
    });
    warm.frame(1.0 / 120.0);
    assert_eq!(warm.state.machine().phase(), NotchPhase::WarmDormant);
    warm_commands.lock().expect("commands").clear();
    warm.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    assert!(!warm.state.machine().has_prewarmed_surface());
    assert!(
        !warm_commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::PrewarmOverlay),
        "WarmDormant already retains a surface"
    );

    let (mut pill, pill_commands) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    });
    pill.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step(&mut pill, 0.5);
    assert_eq!(pill.state.machine().phase(), NotchPhase::CompactPill);
    pill_commands.lock().expect("commands").clear();
    pill.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    assert!(
        !pill_commands
            .lock()
            .expect("commands")
            .contains(&PlatformCommand::PrewarmOverlay),
        "CompactPill is already visible, so content-first-frame is the whole fix"
    );
}

fn live_content_visible(rt: &Runtime<NotchShellState>) -> bool {
    rt.elements()
        .iter()
        .any(|el| el.key.as_deref() == Some(KEY_NOTCH_CONTENT) && !el.exiting && el.opacity > 0.01)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * (sorted.len() - 1) as f64).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

#[test]
fn one_hundred_deep_dormant_wakes_keep_content_latency_within_the_hover_delay() {
    let (mut rt, _) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::ZERO,

        hover_wake_in_fullscreen: true,
    });

    let mut content_ms = Vec::with_capacity(100);
    let mut first_frame_ms = Vec::with_capacity(100);
    for _ in 0..100 {
        rt.update(|state, _| state.set_scene_phase(NotchPhase::DeepDormant));
        // Let the previous trial's expanded body finish its exit before starting the next.
        step(&mut rt, 0.25);
        rt.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
        });

        let mut content_seen = false;
        for _ in 0..40 {
            rt.frame(1.0 / 120.0);
            if live_content_visible(&rt) {
                content_seen = true;
                break;
            }
        }
        assert!(content_seen, "content must appear within 40 frames");
        let sample = rt
            .state
            .wake_trace()
            .latest()
            .copied()
            .expect("wake sample");
        assert_eq!(sample.origin, NotchPhase::DeepDormant);
        content_ms.push(sample.enter_to_content_secs().expect("content timestamp") * 1000.0);
        first_frame_ms.push(
            sample
                .enter_to_first_frame_secs()
                .expect("first frame timestamp")
                * 1000.0,
        );

        // Let the grow spring settle, then park cleanly for the next trial.
        step(&mut rt, 0.6);
        assert!(
            rt.state
                .wake_trace()
                .latest()
                .is_some_and(|s| s.settled_at.is_some())
        );
    }

    content_ms.sort_by(f64::total_cmp);
    first_frame_ms.sort_by(f64::total_cmp);
    let p50 = percentile(&content_ms, 50.0);
    let p95 = percentile(&content_ms, 95.0);
    let frame_p95 = percentile(&first_frame_ms, 95.0);
    eprintln!(
        "WAKE_HEADLESS_OK trials=100 content_p50_ms={p50:.1} content_p95_ms={p95:.1} \
         first_frame_p95_ms={frame_p95:.1}"
    );
    assert!(
        p95 <= 125.0,
        "p95 enter→content {p95:.1} ms must stay within the 100 ms hover delay plus a frame"
    );
    assert!(
        p95 >= 95.0,
        "p95 enter→content {p95:.1} ms indicates content ignored the hover delay"
    );
}

#[test]
fn the_trace_only_marks_a_wake_that_actually_happened_and_is_bounded() {
    let (mut rt, _) = make_runtime(NotchConfig {
        hover_delay: Duration::from_millis(100),
        leave_delay: Duration::ZERO,
        deep_dormant_timeout: Duration::ZERO,

        hover_wake_in_fullscreen: true,
    });
    enter_deep(&mut rt);

    // Enter and leave during the hover delay: no first frame or content may be marked.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
    });
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
    });
    let cancelled = rt.state.wake_trace().latest().copied().expect("cancelled");
    assert!(cancelled.is_complete());
    assert!(cancelled.first_frame_at.is_none());
    assert!(cancelled.content_at.is_none());

    // A later wake appends one sample; the ring stays bounded.
    for _ in 0..20 {
        rt.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
        });
        rt.update(|state, tx| {
            let _ = state.dispatch(PlatformEvent::PointerLeftNotch, tx);
        });
    }
    assert_eq!(
        rt.state.wake_trace().samples().len(),
        glance_core::wake::WAKE_TRACE_CAPACITY
    );
    assert!(
        rt.state
            .wake_trace()
            .latest()
            .is_some_and(|s| !s.is_pending())
    );
    assert!(
        rt.state
            .wake_trace()
            .samples()
            .all(|s| s.origin == NotchPhase::DeepDormant)
    );
    assert_eq!(WakeStage::Settled.label(), "settled");
}
