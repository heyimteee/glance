use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchPhase;
use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsAction;
use glance_core::telemetry::MemoryTelemetry;
use glance_ui::settings::{
    KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT, KEY_SETTINGS_CALENDAR_REQUEST_BTN, KEY_SETTINGS_CLOSE_BTN,
    KEY_SETTINGS_DORMANT_120, KEY_SETTINGS_FS_NOW_PLAYING, KEY_SETTINGS_HOVER_INC,
    KEY_SETTINGS_MEDIA_HELPER_STATUS, KEY_SETTINGS_NAV_GENERAL, KEY_SETTINGS_NAV_MEDIA,
    KEY_SETTINGS_NAV_MEMORY, KEY_SETTINGS_ROOT, KEY_SETTINGS_TOGGLE_AUTO_SWITCH,
    KEY_SETTINGS_TOGGLE_CALENDAR, KEY_SETTINGS_TOGGLE_CAPTURE, KEY_SETTINGS_TOGGLE_MEDIAREMOTE,
    KEY_SETTINGS_TOGGLE_MENUBAR, SETTINGS_WINDOW_SIZE, SettingsWindowState, on_close, on_key,
    on_visibility, poll, view,
};
use rune::{Env, Runtime};

fn sample_displays() -> Vec<DisplayGeometry> {
    vec![
        DisplayGeometry {
            uuid: "UUID-MBP-14".into(),
            display_id: 1,
            name: Some("Built-in Liquid Retina XDR".into()),
            frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
            scale: 2.0,
            safe_area_top: 38.0,
            aux_top_left_width: 646.0,
            aux_top_right_width: 646.0,
            is_primary: true,
        },
        DisplayGeometry {
            uuid: "UUID-STUDIO-27".into(),
            display_id: 2,
            name: Some("Studio Display".into()),
            frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
            visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
            scale: 2.0,
            safe_area_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            is_primary: false,
        },
    ]
}

fn make_settings_runtime() -> (
    Runtime<SettingsWindowState>,
    Arc<Mutex<Vec<SettingsAction>>>,
    Arc<AtomicU64>,
) {
    let actions = Arc::new(Mutex::new(Vec::new()));
    let action_log = Arc::clone(&actions);
    let sample_calls = Arc::new(AtomicU64::new(0));
    let sample_counter = Arc::clone(&sample_calls);

    let mut state = SettingsWindowState::new(AppConfig::default())
        .with_action_sink(Arc::new(move |action| {
            if let Ok(mut guard) = action_log.lock() {
                guard.push(action);
            }
        }))
        .with_telemetry_sampler(Arc::new(move |phase, seq| {
            sample_counter.fetch_add(1, Ordering::Relaxed);
            let footprint = match phase {
                NotchPhase::DeepDormant => 14 * 1024 * 1024,
                NotchPhase::WarmDormant => 17 * 1024 * 1024,
                NotchPhase::CompactPill => 23 * 1024 * 1024,
                NotchPhase::ExpandedNotch => 31 * 1024 * 1024,
            };
            MemoryTelemetry {
                footprint_bytes: footprint,
                footprint_peak_bytes: 34 * 1024 * 1024,
                resident_bytes: footprint + 4 * 1024 * 1024,
                cpu_pct: 0.02,
                open_fds: 18,
                heap_live_bytes: 2 * 1024 * 1024,
                artwork_bytes: 123_904,
                shelf_thumbnail_bytes: 147_456,
                unaccounted_bytes: Some((footprint - 2 * 1024 * 1024 - 123_904 - 147_456) as i64),
                phase,
                sample_seq: seq,
            }
        }));
    state.model_mut().sync_from_notch(
        AppConfig::default(),
        sample_displays(),
        CalendarAuthStatus::Disabled,
        NotchPhase::WarmDormant,
    );

    let mut rt = Runtime::new(state, view, SETTINGS_WINDOW_SIZE, Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, actions, sample_calls)
}

fn click_key(rt: &mut Runtime<SettingsWindowState>, key: &str) {
    let (rect, _) = rt
        .presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?} in Settings tree"));
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
}

#[test]
fn settings_window_schedules_zero_timers_when_closed_or_on_non_memory_tabs() {
    let (mut rt, _actions, sample_calls) = make_settings_runtime();

    // Initially hidden: zero timers, zero samples.
    assert_eq!(rt.wake_deadline(), None);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 0);

    // Open visibly on General: still zero timers, zero samples, zero blurs!
    rt.update(|state, tx| {
        state.open_on_tab(SettingsTab::General, tx);
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.presented(KEY_SETTINGS_ROOT).is_some());
    assert!(rt.elements().iter().all(|e| e.blur == 0.0));
    assert_eq!(rt.wake_deadline(), None);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 0);

    // Switch to Media & Calendar: still zero timers, zero samples.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEDIA);
    assert_eq!(rt.state.model().active_tab(), SettingsTab::MediaAndCalendar);
    assert_eq!(rt.wake_deadline(), None);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 0);

    // Switch to Memory & Performance while visible -> immediate sample + 1.0s wake!
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert_eq!(
        rt.state.model().active_tab(),
        SettingsTab::MemoryAndPerformance
    );
    assert_eq!(sample_calls.load(Ordering::Relaxed), 1);
    let due = rt
        .wake_deadline()
        .expect("Memory tab while visible must schedule 1.0s procwatch wake");
    assert!(
        (due - (rt.clock + 1.0)).abs() < 0.15,
        "expected ~1.0s wake, got due={due:.3} clock={:.3}",
        rt.clock
    );

    // Advance 1.1s -> second sample lands.
    for _ in 0..66 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        sample_calls.load(Ordering::Relaxed) >= 2,
        "expected periodic 1.0s sample on Memory tab"
    );

    // Switch back to General -> telemetry timer is immediately cancelled; stepping past the
    // already-queued Rune deadline runs zero procwatch samples and leaves wake_deadline == None.
    let samples_before_switch = sample_calls.load(Ordering::Relaxed);
    click_key(&mut rt, KEY_SETTINGS_NAV_GENERAL);
    assert_eq!(rt.state.model().active_tab(), SettingsTab::General);
    assert!(
        !rt.state.has_pending_telemetry_timer(),
        "switching off Memory tab must immediately clear internal telemetry timer"
    );
    for _ in 0..70 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        samples_before_switch,
        "switching off Memory tab must never invoke procwatch::snapshot again"
    );
    assert_eq!(
        rt.wake_deadline(),
        None,
        "after stale wake passes, zero timers must remain on General tab"
    );

    // Return to Memory, then hide -> immediately cancels timer, zero samples & wake_deadline == None.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert!(rt.state.has_pending_telemetry_timer());
    let samples_before_hide = sample_calls.load(Ordering::Relaxed);
    rt.update(|state, tx| on_visibility(state, false, tx));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_pending_telemetry_timer());
    for _ in 0..70 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(sample_calls.load(Ordering::Relaxed), samples_before_hide);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "hiding Settings window must leave zero telemetry timers"
    );

    // Re-open on Memory, then close -> immediately cancels timer, zero samples & wake_deadline == None.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_pending_telemetry_timer());
    let samples_before_close = sample_calls.load(Ordering::Relaxed);
    rt.update(on_close);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_pending_telemetry_timer());
    for _ in 0..70 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(sample_calls.load(Ordering::Relaxed), samples_before_close);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "closing Settings window must leave zero telemetry timers"
    );
}

#[test]
fn settings_general_and_media_controls_emit_live_actions_through_seam() {
    let (mut rt, actions, _) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);

    // General controls
    click_key(&mut rt, "settings-display-UUID-STUDIO-27");
    click_key(&mut rt, KEY_SETTINGS_TOGGLE_AUTO_SWITCH);
    click_key(&mut rt, KEY_SETTINGS_FS_NOW_PLAYING);
    click_key(&mut rt, KEY_SETTINGS_HOVER_INC);
    click_key(&mut rt, KEY_SETTINGS_DORMANT_120);
    click_key(&mut rt, KEY_SETTINGS_TOGGLE_CAPTURE);
    click_key(&mut rt, KEY_SETTINGS_TOGGLE_MENUBAR);

    let cfg = rt.state.model().config().clone();
    assert_eq!(
        cfg.preferred_display_uuid.as_deref(),
        Some("UUID-STUDIO-27")
    );
    assert!(!cfg.auto_switch_display);
    assert_eq!(cfg.fullscreen_auto_hide, FullscreenAutoHide::NowPlayingOnly);
    assert_eq!(cfg.hover_delay_ms, 300);
    assert_eq!(cfg.deep_dormant_secs, 120);
    assert!(cfg.exclude_from_capture);
    assert!(!cfg.show_menu_bar_icon);

    assert_eq!(
        actions.lock().expect("actions").len(),
        7,
        "every General mutation must emit a live SettingsAction::ConfigChanged"
    );

    // Media & Calendar tab controls
    actions.lock().expect("actions").clear();
    click_key(&mut rt, KEY_SETTINGS_NAV_MEDIA);
    click_key(&mut rt, KEY_SETTINGS_TOGGLE_MEDIAREMOTE);
    click_key(&mut rt, KEY_SETTINGS_TOGGLE_CALENDAR);
    click_key(&mut rt, KEY_SETTINGS_CALENDAR_REQUEST_BTN);

    let log = actions.lock().expect("actions").clone();
    assert!(
        log.iter()
            .any(|a| matches!(a, SettingsAction::ConfigChanged(c) if !c.universal_media_remote))
    );
    assert!(
        log.iter()
            .any(|a| matches!(a, SettingsAction::ConfigChanged(c) if c.calendar_enabled))
    );
    assert!(log.contains(&SettingsAction::RequestCalendarAccess));
}

#[test]
fn settings_memory_tab_force_deep_dormant_emits_action_and_schedules_rapid_followup_sample() {
    let (mut rt, actions, sample_calls) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);

    let before_samples = sample_calls.load(Ordering::Relaxed);
    click_key(&mut rt, KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT);

    assert!(
        actions
            .lock()
            .expect("actions")
            .contains(&SettingsAction::ForceDeepDormant)
    );
    let due = rt
        .wake_deadline()
        .expect("Force Deep Dormant must schedule rapid follow-up telemetry sample");
    assert!(
        due - rt.clock <= 0.35,
        "expected rapid <= 350ms follow-up sample, got dt={:.3}s",
        due - rt.clock
    );

    // Advance 0.35s -> follow-up sample runs and refreshes telemetry!
    for _ in 0..22 {
        rt.frame(1.0 / 60.0);
    }
    assert!(sample_calls.load(Ordering::Relaxed) > before_samples);
}

#[test]
fn settings_frameless_close_button_and_escape_invoke_close_handler_and_cancel_timers() {
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    let close_count = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&close_count);
    rt.state.set_close_handler(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    }));

    // Open on Memory tab so telemetry timer is active, then click integrated frameless close button.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_pending_telemetry_timer());
    click_key(&mut rt, KEY_SETTINGS_CLOSE_BTN);

    assert_eq!(close_count.load(Ordering::Relaxed), 1);
    assert!(
        !rt.state.has_pending_telemetry_timer(),
        "clicking frameless close button must immediately cancel live telemetry timer"
    );

    // Reopen and press Escape -> also invokes native close handler (`hide()` + `close()`).
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: Default::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(close_count.load(Ordering::Relaxed), 2);
}

#[test]
fn media_tab_discloses_browser_system_helper_status_and_measured_memory() {
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();

    rt.update(|state, tx| {
        state
            .model_mut()
            .sync_media_helper(MediaHelperInfo::active(24 * 1024 * 1024));
        state.open_on_tab(SettingsTab::MediaAndCalendar, tx);
    });
    rt.frame(1.0 / 60.0);

    assert!(rt.presented(KEY_SETTINGS_MEDIA_HELPER_STATUS).is_some());
    assert_eq!(
        rt.state.model().media_helper().status,
        MediaHelperStatus::Active
    );
    assert_eq!(
        rt.state.model().media_helper().memory_bytes,
        Some(24 * 1024 * 1024)
    );

    rt.update(|state, _tx| {
        state
            .model_mut()
            .sync_media_helper(MediaHelperInfo::unavailable("health check failed", None));
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.model().media_helper().status,
        MediaHelperStatus::Unavailable
    );
}
