//! Ticket #27: the persisted animation-speed preference drives one motion language across the
//! notch, the tab capsule, Settings controls and Settings tab content.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::config::AppConfig;
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::motion::MotionSpeed;
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_core::shelf::ShelfEntry;
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_SILHOUETTE, KEY_TAB_ACTIVE_UNDERLINE, NotchShellState, on_key,
    poll, view,
};
use rune::{Env, Runtime};

const KEY_TAB_SHELF: &str = "tab-shelf";

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    for _ in 0..steps {
        rt.frame(1.0 / 120.0);
    }
}

fn make_notch_runtime() -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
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

fn make_tab_runtime(speed: f32) -> Runtime<NotchShellState> {
    let mut state =
        NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default());
    let items: Vec<ShelfEntry> = (0..2)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/file-{i}.txt")))
        .collect();
    state.set_shelf_scene(items, Vec::new());
    state.set_scene_tab(NotchTab::Home);
    state.set_scene_phase(NotchPhase::ExpandedNotch);

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ConfigUpdated(Box::new(AppConfig {
                motion_speed: MotionSpeed::new(speed),
                ..AppConfig::default()
            })),
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    rt
}

fn set_speed(rt: &mut Runtime<NotchShellState>, speed: f32) {
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::ConfigUpdated(Box::new(AppConfig {
                motion_speed: MotionSpeed::new(speed),
                ..AppConfig::default()
            })),
            tx,
        );
    });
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

fn frames_until_content(rt: &mut Runtime<NotchShellState>) -> usize {
    for frame in 0..180 {
        if rt.presented(KEY_NOTCH_CONTENT).is_some() {
            return frame;
        }
        rt.frame(1.0 / 120.0);
    }
    panic!("expanded content never mounted within 1.5s");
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
    rt.frame(1.0 / 120.0);
}

#[test]
fn content_is_on_the_first_grow_frame_at_every_speed() {
    // Ticket #31 removes the blank content gate: the body must be visible on the very first
    // frame after expansion starts, whether the shell grows at Calm, Balanced or Snappy.
    for speed in [0.5, 1.0, 2.0] {
        let (mut rt, _) = make_notch_runtime();
        set_speed(&mut rt, speed);
        expand_from_compact(&mut rt);

        rt.frame(1.0 / 120.0);
        assert!(
            rt.presented(KEY_NOTCH_SILHOUETTE).is_some(),
            "{speed}x: the first grow frame must be visible"
        );
        assert!(
            rt.presented(KEY_NOTCH_CONTENT).is_some(),
            "{speed}x: expanded content must be present on the first grow frame"
        );
        assert_eq!(
            frames_until_content(&mut rt),
            0,
            "{speed}x: content was already visible before stepping"
        );
    }
}

#[test]
fn shell_growth_is_measurably_further_along_at_snappy_than_calm() {
    let (mut calm, _) = make_notch_runtime();
    set_speed(&mut calm, 0.5);
    expand_from_compact(&mut calm);

    let (mut snappy, _) = make_notch_runtime();
    set_speed(&mut snappy, 2.0);
    expand_from_compact(&mut snappy);

    // Consume the priming frame and start both grow springs on the same frame.
    calm.frame(1.0 / 120.0);
    snappy.frame(1.0 / 120.0);
    for _ in 0..10 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let (calm_rect, _) = calm.presented(KEY_NOTCH_SILHOUETTE).expect("calm shell");
    let (snappy_rect, _) = snappy
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("snappy shell");
    assert!(
        snappy_rect[2] > calm_rect[2] + 10.0,
        "Snappy must grow the shell further in the same 10 frames: \
         calm_w={}, snappy_w={}",
        calm_rect[2],
        snappy_rect[2]
    );
}

#[test]
fn tab_underline_flies_faster_at_snappy_than_at_calm() {
    let mut calm = make_tab_runtime(0.5);
    let mut snappy = make_tab_runtime(2.0);
    step_seconds(&mut calm, 0.2);
    step_seconds(&mut snappy, 0.2);

    let (calm_home, _) = calm
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("calm home underline");
    let (snappy_home, _) = snappy
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("snappy home underline");

    click_key(&mut calm, KEY_TAB_SHELF);
    click_key(&mut snappy, KEY_TAB_SHELF);
    for _ in 0..10 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let (calm_rect, _) = calm
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("calm underline");
    let (snappy_rect, _) = snappy
        .presented(KEY_TAB_ACTIVE_UNDERLINE)
        .expect("snappy underline");
    let calm_progress = calm_rect[0] - calm_home[0];
    let snappy_progress = snappy_rect[0] - snappy_home[0];
    assert!(
        snappy_progress > calm_progress + 3.0,
        "the underline must fly faster at 2.0x: calm_dx={calm_progress}, \
         snappy_dx={snappy_progress}"
    );
}
