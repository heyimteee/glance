//! Ticket #27: the persisted animation-speed preference drives one motion language across the
//! notch, the tab capsule, Settings controls and Settings tab content.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::config::AppConfig;
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::motion::{MotionSpeed, MotionSpeedTier};
use glance_core::platform::{PlatformCommand, PlatformEvent, SettingsTab};
use glance_core::settings::SettingsAction;
use glance_core::shelf::ShelfItem;
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use glance_ui::settings::{
    KEY_SETTINGS_MOTION_BALANCED, KEY_SETTINGS_MOTION_CALM, KEY_SETTINGS_MOTION_PREVIEW,
    KEY_SETTINGS_MOTION_PREVIEW_KNOB, KEY_SETTINGS_MOTION_REDUCE_NOTE, KEY_SETTINGS_MOTION_SNAPPY,
    KEY_SETTINGS_NAV_GENERAL, KEY_SETTINGS_NAV_MEMORY, KEY_SETTINGS_TOGGLE_MENUBAR,
    SETTINGS_WINDOW_SIZE, SettingsWindowState, on_key as settings_on_key, poll as settings_poll,
    view as settings_view,
};
use rune::{Env, Runtime};

const KEY_TAB_SHELF: &str = "tab-shelf";
const KEY_ACTIVE_CAPSULE: &str = "tab-active-capsule";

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
    let items: Vec<ShelfItem> = (0..2)
        .map(|i| ShelfItem::from_path(format!("/Users/tester/Files/file-{i}.txt")))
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

fn make_settings_runtime() -> (
    Runtime<SettingsWindowState>,
    Arc<Mutex<Vec<SettingsAction>>>,
) {
    let actions = Arc::new(Mutex::new(Vec::new()));
    let action_log = Arc::clone(&actions);
    let mut state =
        SettingsWindowState::new(AppConfig::default()).with_action_sink(Arc::new(move |action| {
            if let Ok(mut guard) = action_log.lock() {
                guard.push(action);
            }
        }));
    state.model_mut().sync_from_notch(
        AppConfig::default(),
        Vec::new(),
        glance_core::calendar::CalendarAuthStatus::Disabled,
        NotchPhase::WarmDormant,
    );
    let mut rt = Runtime::new(
        state,
        settings_view,
        SETTINGS_WINDOW_SIZE,
        Env::new(true, 2.0),
    );
    rt.poll = Some(settings_poll);
    rt.on_key = Some(settings_on_key);
    rt.frame(0.0);
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);
    (rt, actions)
}

fn click_settings_key(rt: &mut Runtime<SettingsWindowState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected Settings key {key:?}"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
}

fn text_of(rt: &Runtime<SettingsWindowState>, key: &str) -> Option<String> {
    rt.elements()
        .iter()
        .find(|el| el.key.as_deref() == Some(key) && !el.exiting)
        .and_then(|el| el.text.clone())
}

#[test]
fn settings_exposes_calm_balanced_and_snappy_as_persisted_live_detents() {
    let (mut rt, actions) = make_settings_runtime();
    let hover_before = rt.state.model().config().hover_delay_ms;

    click_settings_key(&mut rt, KEY_SETTINGS_MOTION_SNAPPY);
    let cfg = rt.state.model().config().clone();
    assert_eq!(cfg.motion_speed.get(), 2.0);
    assert_eq!(cfg.motion_speed.tier(), MotionSpeedTier::Snappy);
    assert_eq!(
        text_of(&rt, "settings-motion-speed-value").as_deref(),
        Some("2.0×")
    );
    assert!(
        actions
            .lock()
            .expect("actions")
            .iter()
            .any(|a| matches!(a, SettingsAction::ConfigChanged(c) if c.motion_speed.get() == 2.0)),
        "Snappy must emit one live ConfigChanged for the notch host to persist"
    );

    click_settings_key(&mut rt, KEY_SETTINGS_MOTION_CALM);
    assert_eq!(rt.state.model().config().motion_speed.get(), 0.5);
    assert_eq!(
        text_of(&rt, "settings-motion-speed-value").as_deref(),
        Some("0.5×")
    );

    click_settings_key(&mut rt, KEY_SETTINGS_MOTION_BALANCED);
    assert_eq!(rt.state.model().config().motion_speed.get(), 1.0);
    assert_eq!(rt.state.model().config().hover_delay_ms, hover_before);
    assert_eq!(
        rt.state.model().config().hover_delay_ms,
        100,
        "hover reveal delay remains a separate preference"
    );
}

#[test]
fn reduce_motion_disables_the_speed_control_and_explains_why() {
    let (mut rt, actions) = make_settings_runtime();
    rt.set_system_reduced_motion(true);
    rt.frame(1.0 / 60.0);

    assert!(
        rt.presented(KEY_SETTINGS_MOTION_REDUCE_NOTE).is_some(),
        "Reduce Motion must explain that the speed is locked"
    );

    click_settings_key(&mut rt, KEY_SETTINGS_MOTION_SNAPPY);
    click_settings_key(&mut rt, KEY_SETTINGS_MOTION_CALM);
    assert_eq!(
        rt.state.model().config().motion_speed.get(),
        1.0,
        "a disabled speed control must not change the preference"
    );
    assert!(
        actions.lock().expect("actions").is_empty(),
        "a disabled speed control must emit no config changes"
    );
}

#[test]
fn the_motion_preview_track_moves_faster_at_snappy_than_at_calm() {
    let (mut calm, _) = make_settings_runtime();
    calm.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(0.5);
    });
    calm.frame(1.0 / 60.0);

    let (mut snappy, _) = make_settings_runtime();
    snappy.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(2.0);
    });
    snappy.frame(1.0 / 60.0);

    click_settings_key(&mut calm, KEY_SETTINGS_MOTION_PREVIEW);
    click_settings_key(&mut snappy, KEY_SETTINGS_MOTION_PREVIEW);

    for _ in 0..5 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let (calm_rect, _) = calm
        .presented(KEY_SETTINGS_MOTION_PREVIEW_KNOB)
        .expect("calm preview knob");
    let (snappy_rect, _) = snappy
        .presented(KEY_SETTINGS_MOTION_PREVIEW_KNOB)
        .expect("snappy preview knob");
    assert!(
        snappy_rect[0] > calm_rect[0] + 2.0,
        "Snappy must move the preview knob measurably further than Calm: \
         calm_x={}, snappy_x={}",
        calm_rect[0],
        snappy_rect[0]
    );
}

#[test]
fn content_mount_timing_doubles_from_snappy_to_calm() {
    let (mut snappy, _) = make_notch_runtime();
    set_speed(&mut snappy, 2.0);
    expand_from_compact(&mut snappy);
    let snappy_frames = frames_until_content(&mut snappy);

    let (mut balanced, _) = make_notch_runtime();
    set_speed(&mut balanced, 1.0);
    expand_from_compact(&mut balanced);
    let balanced_frames = frames_until_content(&mut balanced);

    let (mut calm, _) = make_notch_runtime();
    set_speed(&mut calm, 0.5);
    expand_from_compact(&mut calm);
    let calm_frames = frames_until_content(&mut calm);

    assert!(
        snappy_frames < balanced_frames && balanced_frames < calm_frames,
        "content mount must follow the shared speed: snappy={snappy_frames} \
         balanced={balanced_frames} calm={calm_frames} frames"
    );
    assert!(
        (14..=28).contains(&snappy_frames),
        "2.0x should mount content near 0.15s, got {snappy_frames} frames"
    );
    assert!(
        (30..=48).contains(&balanced_frames),
        "1.0x should mount content near 0.30s, got {balanced_frames} frames"
    );
    assert!(
        (60..=90).contains(&calm_frames),
        "0.5x should mount content near 0.60s, got {calm_frames} frames"
    );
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
fn tab_capsule_flies_faster_at_snappy_than_at_calm() {
    let mut calm = make_tab_runtime(0.5);
    let mut snappy = make_tab_runtime(2.0);
    step_seconds(&mut calm, 0.2);
    step_seconds(&mut snappy, 0.2);

    let (calm_home, _) = calm.presented(KEY_ACTIVE_CAPSULE).expect("calm home");
    let (snappy_home, _) = snappy.presented(KEY_ACTIVE_CAPSULE).expect("snappy home");

    click_key(&mut calm, KEY_TAB_SHELF);
    click_key(&mut snappy, KEY_TAB_SHELF);
    for _ in 0..10 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let (calm_rect, _) = calm.presented(KEY_ACTIVE_CAPSULE).expect("calm capsule");
    let (snappy_rect, _) = snappy
        .presented(KEY_ACTIVE_CAPSULE)
        .expect("snappy capsule");
    let calm_progress = calm_rect[0] - calm_home[0];
    let snappy_progress = snappy_rect[0] - snappy_home[0];
    assert!(
        snappy_progress > calm_progress + 3.0,
        "the capsule must fly faster at 2.0x: calm_dx={calm_progress}, \
         snappy_dx={snappy_progress}"
    );
}

#[test]
fn toggle_thumb_springs_faster_at_snappy_than_at_calm() {
    let (mut calm, _) = make_settings_runtime();
    calm.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(0.5);
    });
    calm.frame(1.0 / 60.0);

    let (mut snappy, _) = make_settings_runtime();
    snappy.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(2.0);
    });
    snappy.frame(1.0 / 60.0);

    let (calm_before, _) = calm
        .presented("settings-toggle-menubar-knob")
        .expect("calm toggle knob at rest");
    let (snappy_before, _) = snappy
        .presented("settings-toggle-menubar-knob")
        .expect("snappy toggle knob at rest");

    click_settings_key(&mut calm, KEY_SETTINGS_TOGGLE_MENUBAR);
    click_settings_key(&mut snappy, KEY_SETTINGS_TOGGLE_MENUBAR);
    for _ in 0..4 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let (calm_knob, _) = calm
        .presented("settings-toggle-menubar-knob")
        .expect("calm toggle knob");
    let (snappy_knob, _) = snappy
        .presented("settings-toggle-menubar-knob")
        .expect("snappy toggle knob");
    let calm_dx = calm_knob[0] - calm_before[0];
    let snappy_dx = snappy_knob[0] - snappy_before[0];
    assert!(
        snappy_dx < calm_dx - 1.0,
        "Snappy must move the toggle thumb faster (unchecked moves left): \
         calm_dx={calm_dx}, snappy_dx={snappy_dx} \
         (calm {calm_before:?}->{calm_knob:?}, snappy {snappy_before:?}->{snappy_knob:?})"
    );
}

#[test]
fn settings_tab_content_enters_and_exits_on_the_shared_speed() {
    let (mut calm, _) = make_settings_runtime();
    calm.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(0.5);
    });
    calm.frame(1.0 / 60.0);

    let (mut snappy, _) = make_settings_runtime();
    snappy.update(|state, _tx| {
        let _ = state.model_mut().set_motion_speed(2.0);
    });
    snappy.frame(1.0 / 60.0);

    click_settings_key(&mut calm, KEY_SETTINGS_NAV_GENERAL);
    click_settings_key(&mut snappy, KEY_SETTINGS_NAV_GENERAL);
    click_settings_key(&mut calm, KEY_SETTINGS_NAV_MEMORY);
    click_settings_key(&mut snappy, KEY_SETTINGS_NAV_MEMORY);

    for _ in 0..20 {
        calm.frame(1.0 / 120.0);
        snappy.frame(1.0 / 120.0);
    }

    let calm_still_exiting = calm
        .elements()
        .iter()
        .any(|el| el.key.as_deref() == Some("settings-tab-general"));
    let snappy_still_exiting = snappy
        .elements()
        .iter()
        .any(|el| el.key.as_deref() == Some("settings-tab-general"));
    assert!(
        calm_still_exiting,
        "Calm must still be running the longer exit transition at ~0.17s"
    );
    assert!(
        !snappy_still_exiting,
        "Snappy must finish the exit transition within ~0.17s"
    );
    assert!(
        snappy.presented("settings-tab-memory").is_some(),
        "the destination tab must be present in both cases"
    );
}
