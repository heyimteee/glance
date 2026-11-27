use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::{AppConfig, FullscreenAutoHide};
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::NotchPhase;
use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsAction;
use glance_core::telemetry::{BudgetHealth, MemoryTelemetry};
use glance_ui::settings::{
    APP_VERSION_LABEL, KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT, KEY_SETTINGS_BTN_REFRESH,
    KEY_SETTINGS_CALENDAR_PRIVACY_BTN, KEY_SETTINGS_CALENDAR_REQUEST_BTN, KEY_SETTINGS_CLOSE_BTN,
    KEY_SETTINGS_DORMANT_120, KEY_SETTINGS_DRAG_HEADER, KEY_SETTINGS_FS_NOW_PLAYING,
    KEY_SETTINGS_HOVER_INC, KEY_SETTINGS_MEDIA_HELPER_STATUS, KEY_SETTINGS_NAV_GENERAL,
    KEY_SETTINGS_NAV_MEDIA, KEY_SETTINGS_NAV_MEMORY, KEY_SETTINGS_ROOT,
    KEY_SETTINGS_TOGGLE_AUTO_SWITCH, KEY_SETTINGS_TOGGLE_CALENDAR, KEY_SETTINGS_TOGGLE_CAPTURE,
    KEY_SETTINGS_TOGGLE_MEDIAREMOTE, KEY_SETTINGS_TOGGLE_MENUBAR, MEASURING_FOOTPRINT_LABEL,
    SETTINGS_WINDOW_SIZE, SETTLE_SAMPLE_SECS, SettingsWindowState, on_close, on_key, on_visibility,
    poll, view,
};
use glance_ui::theme::Palette;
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
    make_settings_runtime_for_appearance(true)
}

fn make_settings_runtime_for_appearance(
    dark: bool,
) -> (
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

    let mut rt = Runtime::new(state, view, SETTINGS_WINDOW_SIZE, Env::new(dark, 2.0));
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

fn advance(rt: &mut Runtime<SettingsWindowState>, seconds: f64) {
    let steps = (seconds * 60.0).ceil() as usize;
    for _ in 0..steps {
        rt.frame(1.0 / 60.0);
    }
}

fn has_text(rt: &Runtime<SettingsWindowState>, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.text.as_deref() == Some(needle))
}

fn has_text_containing(rt: &Runtime<SettingsWindowState>, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.text.as_deref().is_some_and(|t| t.contains(needle)))
}

fn element(rt: &Runtime<SettingsWindowState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key:?}"))
}

#[test]
fn settings_full_width_drag_header_moves_the_window_and_close_button_does_not() {
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);

    let (root, _) = rt.presented(KEY_SETTINGS_ROOT).expect("settings root");
    let (header, _) = rt
        .presented(KEY_SETTINGS_DRAG_HEADER)
        .expect("full-width drag header must render");
    assert!(
        (header[0] - root[0]).abs() < 0.5 && (header[2] - root[2]).abs() < 0.5,
        "drag header must span the full window width: header={header:?} root={root:?}"
    );
    assert!(
        header[1] <= root[1] + 0.5,
        "drag header must sit at the top of the window: header={header:?} root={root:?}"
    );

    // A press on bare header space asks the native host to move the window.
    rt.pointer_move(360.0, header[1] + header[3] * 0.5);
    rt.pointer_down(360.0, header[1] + header[3] * 0.5);
    assert_eq!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "pressing the full-width header must request a native window drag"
    );
    rt.pointer_up(360.0, header[1] + header[3] * 0.5);

    // The interactive close control keeps its press; it never starts a window drag.
    let (close, _) = rt
        .presented(KEY_SETTINGS_CLOSE_BTN)
        .expect("close control in the drag header");
    let cx = close[0] + close[2] * 0.5;
    let cy = close[1] + close[3] * 0.5;
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    assert_ne!(
        rt.take_titlebar_action(),
        Some(rune::TitlebarAction::Drag),
        "the close control is marked no-drag and must keep its own press"
    );
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
}

#[test]
fn settings_window_samples_immediately_once_and_settles_once_with_zero_periodic_timers() {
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

    // Switch to Memory & Performance: one immediate sample + one one-shot settle sample.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert_eq!(
        rt.state.model().active_tab(),
        SettingsTab::MemoryAndPerformance
    );
    assert_eq!(sample_calls.load(Ordering::Relaxed), 1);
    let settle_due = rt
        .wake_deadline()
        .expect("Memory tab must schedule exactly one settle sample");
    assert!(
        (settle_due - rt.clock - SETTLE_SAMPLE_SECS).abs() < 0.02,
        "expected the settle sample ~{SETTLE_SAMPLE_SECS}s after visibility, got dt={:.3}s",
        settle_due - rt.clock
    );
    assert!(rt.state.has_pending_telemetry_timer());
    assert!(
        !rt.state.is_measuring(),
        "a tab change shows its immediate sample; only an open/show withholds it"
    );
    assert!(
        has_text(&rt, "17.0 MB"),
        "the tab-change immediate sample is displayed directly"
    );

    // The immediate sample feeds the peak/gauges; the settle sample refreshes the value.
    assert_eq!(sample_calls.load(Ordering::Relaxed), 1);
    advance(&mut rt, SETTLE_SAMPLE_SECS - 0.2);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        1,
        "the settle sample must not fire early"
    );
    advance(&mut rt, 0.35);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        2,
        "exactly one settle sample refreshes the tab-change value"
    );
    assert!(
        !rt.state.is_measuring(),
        "the settle sample publishes the current footprint"
    );
    assert!(!rt.state.has_pending_telemetry_timer());
    assert_eq!(
        rt.wake_deadline(),
        None,
        "the settle sample must not schedule a periodic procwatch wake"
    );

    // Time passing runs no further samples: no 1s/5s repaint loop.
    advance(&mut rt, 3.0);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        2,
        "no periodic procwatch sample on the Memory tab"
    );
    assert_eq!(rt.wake_deadline(), None);

    // Refresh samples once more and schedules nothing.
    click_key(&mut rt, KEY_SETTINGS_BTN_REFRESH);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 3);
    assert_eq!(rt.wake_deadline(), None);
    advance(&mut rt, 1.2);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 3);

    // Switch back to General: no timer, no further samples.
    let samples_before_switch = sample_calls.load(Ordering::Relaxed);
    click_key(&mut rt, KEY_SETTINGS_NAV_GENERAL);
    assert_eq!(rt.state.model().active_tab(), SettingsTab::General);
    assert!(!rt.state.has_pending_telemetry_timer());
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), samples_before_switch);
    assert_eq!(rt.wake_deadline(), None);

    // Return to Memory (immediate + settle), then hide: both cancelled, no sample while hidden.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert!(rt.state.has_pending_telemetry_timer());
    let samples_before_hide = sample_calls.load(Ordering::Relaxed);
    rt.update(|state, tx| on_visibility(state, false, tx));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_pending_telemetry_timer());
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), samples_before_hide);
    assert_eq!(rt.wake_deadline(), None);

    // Re-open on Memory, then close: zero timers remain.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_pending_telemetry_timer());
    assert!(
        rt.state.is_measuring(),
        "a real open withholds the immediate sample behind the measuring placeholder"
    );
    let samples_before_close = sample_calls.load(Ordering::Relaxed);
    rt.update(on_close);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_pending_telemetry_timer());
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), samples_before_close);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn settings_warm_reopen_host_show_notification_does_not_rearm_the_settle() {
    let (mut rt, _actions, sample_calls) = make_settings_runtime();

    // First open on Memory, settle, then close the window (hide + the host's visibility).
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 2);
    assert!(!rt.state.has_pending_telemetry_timer());
    rt.update(on_close);
    rt.update(|state, tx| on_visibility(state, false, tx));
    rt.frame(1.0 / 60.0);
    let samples_closed = sample_calls.load(Ordering::Relaxed);

    // Warm reopen: the app calls `open_on_tab` on the retained runtime and then shows the
    // native window, which the host reports as a visibility notification. That notification is
    // the same open, not a second one: it must not take another immediate sample, must not
    // re-arm the settle, and must keep the warm open on the same one-shot settle.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        samples_closed + 1,
        "the warm open samples once"
    );
    let settle_due = rt
        .wake_deadline()
        .expect("the warm open arms exactly one settle wake");
    rt.update(|state, tx| on_visibility(state, true, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        samples_closed + 1,
        "the host's show notification must not add a second immediate sample"
    );
    assert_eq!(
        rt.wake_deadline(),
        Some(settle_due),
        "the host's show notification must not re-arm the settle sample"
    );

    // The warm settle lands and publishes a timer-free readout.
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        samples_closed + 2,
        "the warm open takes exactly one settle sample"
    );
    assert!(!rt.state.has_pending_telemetry_timer());
    assert!(!rt.state.is_measuring());
    assert_eq!(rt.state.displayed_current_mb(), Some(17.0));
    assert!(has_text(&rt, "17.0 MB"), "the warm settle must render");
    assert!(
        !has_text(&rt, MEASURING_FOOTPRINT_LABEL),
        "the warm readout must leave Measuring…"
    );

    // A macOS show notification can land after the settle has already fired. It must not
    // restart Measuring, sample again, or leave a pending timer at the readout instant.
    rt.update(|state, tx| on_visibility(state, true, tx));
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.is_measuring(),
        "a duplicate show notification must not re-enter Measuring"
    );
    assert!(
        !rt.state.has_pending_telemetry_timer(),
        "a duplicate show notification must not arm another settle"
    );
    assert_eq!(rt.state.displayed_current_mb(), Some(17.0));
    assert!(has_text(&rt, "17.0 MB"));
    assert!(!has_text(&rt, MEASURING_FOOTPRINT_LABEL));
    assert_eq!(rt.wake_deadline(), None);
    advance(&mut rt, 3.0);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        samples_closed + 2,
        "a duplicate show notification takes no sample"
    );
}

#[test]
fn settings_delayed_show_notification_after_the_warm_settle_keeps_the_readout_timer_free() {
    let (mut rt, _actions, sample_calls) = make_settings_runtime();

    // Warm host: first open settles, then closes (hide).
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    rt.update(on_close);
    rt.update(|state, tx| on_visibility(state, false, tx));
    rt.frame(1.0 / 60.0);

    // Warm reopen and settle: this is the readout instant the diagnostic samples.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    let settled_samples = sample_calls.load(Ordering::Relaxed);
    assert!(!rt.state.has_pending_telemetry_timer());
    assert!(!rt.state.is_measuring());
    let settled_display = rt
        .state
        .displayed_current_mb()
        .expect("the warm settle publishes the current footprint");

    // The host's show notification can arrive after that settle. It must not restart Measuring,
    // take another sample, or leave a pending telemetry wake at the readout instant.
    rt.update(|state, tx| on_visibility(state, true, tx));
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.is_measuring(),
        "a delayed show notification must not re-enter Measuring"
    );
    assert!(
        !rt.state.has_pending_telemetry_timer(),
        "a delayed show notification must not leave a pending settle timer"
    );
    assert_eq!(rt.state.displayed_current_mb(), Some(settled_display));
    assert_eq!(rt.wake_deadline(), None);
    advance(&mut rt, 3.0);
    assert_eq!(
        sample_calls.load(Ordering::Relaxed),
        settled_samples,
        "a delayed show notification must not take another sample"
    );
}

#[test]
fn settings_settle_sample_is_cancelled_by_tab_change_hide_and_close() {
    let (mut rt, _actions, sample_calls) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 1);
    assert!(rt.wake_deadline().is_some());

    // Tab change before 2.5 s cancels the pending settle sample: even if Rune keeps the
    // already-scheduled one-shot wake, its poll takes no sample.
    click_key(&mut rt, KEY_SETTINGS_NAV_GENERAL);
    assert!(!rt.state.has_pending_telemetry_timer());
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 1);
    assert_eq!(rt.wake_deadline(), None);

    // Re-entering Memory takes a fresh immediate sample and reschedules one settle.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 2);
    assert!(rt.wake_deadline().is_some());
    advance(&mut rt, 2.6);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 3);
    assert_eq!(rt.wake_deadline(), None);

    // A hidden window never samples; showing it again takes a fresh immediate + settle pair.
    rt.update(|state, tx| on_visibility(state, false, tx));
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 3);
    rt.update(|state, tx| on_visibility(state, true, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 4);
    assert!(rt.wake_deadline().is_some());

    // Closing cancels the outstanding settle sample for good.
    rt.update(on_close);
    assert!(!rt.state.has_pending_telemetry_timer());
    advance(&mut rt, 3.0);
    assert_eq!(sample_calls.load(Ordering::Relaxed), 4);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn settings_memory_readout_labels_current_footprint_and_lifetime_peak_separately() {
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);

    assert!(
        has_text(&rt, "CURRENT FOOTPRINT"),
        "the current physical footprint must be labelled as current"
    );
    assert!(
        has_text(&rt, "Lifetime peak"),
        "the process lifetime maximum must be labelled as a lifetime peak"
    );
    assert!(
        !has_text(&rt, "Peak"),
        "the bare 'Peak' label must be gone so it cannot be read as the current footprint"
    );
    assert!(
        has_text(&rt, MEASURING_FOOTPRINT_LABEL),
        "the current value starts neutral while the settle sample is pending"
    );
    assert!(
        has_text(&rt, "34.0 MB"),
        "the lifetime peak is available immediately from the first sample"
    );

    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert!(has_text(&rt, "17.0 MB"), "current footprint value missing");
    assert!(
        !has_text(&rt, MEASURING_FOOTPRINT_LABEL),
        "the measuring placeholder must disappear once settled"
    );
    assert!(
        has_text(&rt, "34.0 MB"),
        "lifetime peak value must stay visibly separate from the current value"
    );
}

#[test]
fn settings_first_paint_peak_is_replaced_by_the_settled_current_footprint() {
    const MIB: u64 = 1024 * 1024;
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    rt.state.set_telemetry_sampler(Arc::new(|phase, seq| {
        // The first open samples the compositor's first-paint peak; the one-shot settle
        // sample reads the real steady footprint while the lifetime peak keeps the maximum.
        let footprint_bytes = if seq <= 1 {
            180 * MIB
        } else {
            (42.9 * MIB as f64) as u64
        };
        MemoryTelemetry {
            footprint_bytes,
            footprint_peak_bytes: 210 * MIB,
            resident_bytes: footprint_bytes + 4 * MIB,
            cpu_pct: 0.02,
            open_fds: 18,
            heap_live_bytes: 2 * MIB,
            artwork_bytes: 123_904,
            shelf_thumbnail_bytes: 147_456,
            unaccounted_bytes: Some((footprint_bytes - 2 * MIB) as i64),
            phase,
            sample_seq: seq,
        }
    }));

    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.is_measuring(),
        "an open must start in the measuring state"
    );
    assert_eq!(
        rt.state.displayed_current_mb(),
        None,
        "the gate-facing displayed value must be withheld while measuring"
    );
    assert!(
        has_text(&rt, MEASURING_FOOTPRINT_LABEL),
        "the current footprint must render as Measuring… at open"
    );
    assert!(
        !has_text(&rt, "180.0 MB"),
        "the first-paint compositor peak must never be shown as the current footprint"
    );
    assert!(
        has_text(&rt, "210.0 MB"),
        "the lifetime peak kept from the immediate sample stays visible while measuring"
    );
    assert_eq!(
        rt.state.model().telemetry().sample_seq,
        1,
        "the immediate sample still feeds the telemetry sequence"
    );

    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert!(
        !has_text(&rt, MEASURING_FOOTPRINT_LABEL),
        "the measuring placeholder must disappear once the settle sample lands"
    );
    assert!(
        has_text(&rt, "42.9 MB"),
        "the settle sample must publish the settled current footprint"
    );
    assert!(
        !has_text(&rt, "180.0 MB"),
        "the stale first-paint peak must never be shown as the current footprint"
    );
    let displayed = rt
        .state
        .displayed_current_mb()
        .expect("the settled display must publish a value");
    assert!(
        (displayed - 42.9).abs() < 0.001,
        "the displayed value must be the settled current footprint, got {displayed:.4}"
    );
    assert!(
        has_text(&rt, "210.0 MB"),
        "the lifetime peak remains a separate stat"
    );
}

fn synthetic_telemetry(phase: NotchPhase, seq: u64, footprint_bytes: u64) -> MemoryTelemetry {
    MemoryTelemetry {
        footprint_bytes,
        footprint_peak_bytes: 210 * 1024 * 1024,
        resident_bytes: footprint_bytes + 4 * 1024 * 1024,
        cpu_pct: 0.02,
        open_fds: 18,
        heap_live_bytes: 2 * 1024 * 1024,
        artwork_bytes: 123_904,
        shelf_thumbnail_bytes: 147_456,
        unaccounted_bytes: Some((footprint_bytes - 2 * 1024 * 1024) as i64),
        phase,
        sample_seq: seq,
    }
}

#[test]
fn settings_refresh_and_trim_show_their_immediate_sample_instead_of_measuring() {
    const MIB: u64 = 1024 * 1024;
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    let calls = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&calls);
    rt.state.set_telemetry_sampler(Arc::new(move |phase, seq| {
        counter.fetch_add(1, Ordering::Relaxed);
        let footprint_bytes = match seq {
            0 | 1 | 4 => 180 * MIB,
            2 => (43.0 * MIB as f64) as u64,
            _ => (41.5 * MIB as f64) as u64,
        };
        synthetic_telemetry(phase, seq, footprint_bytes)
    }));

    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.is_measuring());
    assert!(!has_text(&rt, "180.0 MB"));
    assert!(has_text(&rt, MEASURING_FOOTPRINT_LABEL));

    // Refresh is an explicit user action: it samples and shows the value immediately.
    click_key(&mut rt, KEY_SETTINGS_BTN_REFRESH);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(
        !rt.state.is_measuring(),
        "Refresh must leave the measuring state and publish its sample"
    );
    assert!(!has_text(&rt, MEASURING_FOOTPRINT_LABEL));
    assert!(has_text(&rt, "43.0 MB"));

    // The one settle sample scheduled by the open still fires exactly once afterwards.
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert!(has_text(&rt, "41.5 MB"));
    assert!(!rt.state.has_pending_telemetry_timer());

    // A fresh open measures again; Trim & Park shows its immediate sample without waiting
    // for the +300 ms follow-up.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.is_measuring());
    click_key(&mut rt, KEY_SETTINGS_BTN_FORCE_DEEP_DORMANT);
    assert_eq!(calls.load(Ordering::Relaxed), 5);
    assert!(
        !rt.state.is_measuring(),
        "Trim & Park must publish its immediate sample instead of measuring"
    );
    assert!(!has_text(&rt, MEASURING_FOOTPRINT_LABEL));
    assert!(has_text(&rt, "41.5 MB"));
    assert!(rt.state.has_pending_telemetry_timer());
}

#[test]
fn settings_tab_change_shows_the_immediate_sample_without_the_measuring_placeholder() {
    const MIB: u64 = 1024 * 1024;
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    let calls = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&calls);
    rt.state.set_telemetry_sampler(Arc::new(move |phase, seq| {
        counter.fetch_add(1, Ordering::Relaxed);
        let footprint_bytes = match seq {
            1 => 44 * MIB,
            _ => (42.5 * MIB as f64) as u64,
        };
        synthetic_telemetry(phase, seq, footprint_bytes)
    }));

    // Opening on General takes no sample and never measures.
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(!rt.state.is_measuring());

    // Entering Memory is a tab change inside an already-painted window: the immediate sample
    // is shown directly, and one settle sample still refreshes it.
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(
        !rt.state.is_measuring(),
        "a tab change must show its immediate sample, not the measuring placeholder"
    );
    assert!(!has_text(&rt, MEASURING_FOOTPRINT_LABEL));
    assert!(has_text(&rt, "44.0 MB"));
    assert!(rt.state.has_pending_telemetry_timer());

    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(has_text(&rt, "42.5 MB"));
    assert!(!rt.state.has_pending_telemetry_timer());

    // Leaving and re-entering Memory takes a fresh immediate sample and shows it at once.
    click_key(&mut rt, KEY_SETTINGS_NAV_GENERAL);
    click_key(&mut rt, KEY_SETTINGS_NAV_MEMORY);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert!(!rt.state.is_measuring());
    assert!(has_text(&rt, "42.5 MB"));
}

#[test]
fn settings_memory_cockpit_uses_the_55_mb_settings_open_budget_in_deep_dormant() {
    const MIB: u64 = 1024 * 1024;
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    rt.state.set_telemetry_sampler(Arc::new(|_phase, seq| {
        synthetic_telemetry(NotchPhase::DeepDormant, seq, 43 * MIB)
    }));

    rt.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    rt.frame(1.0 / 60.0);
    advance(&mut rt, SETTLE_SAMPLE_SECS + 0.2);

    assert!(
        has_text(&rt, "43.0 MB"),
        "the settled current footprint must render"
    );
    assert!(
        has_text(&rt, "Notch: Deep Dormant"),
        "the notch phase stays a separate label"
    );
    assert!(
        has_text(&rt, "≤ 55 MB"),
        "the Memory tab budget must be the Settings-open ceiling, not 18 MB"
    );
    assert!(
        !has_text(&rt, "≤ 18 MB"),
        "the Deep Dormant phase ceiling must not flag the Settings window itself"
    );
    assert_eq!(
        rt.state.memory_budget_health(),
        BudgetHealth::Healthy,
        "43 MB against 55 MB must be healthy, not over budget"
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
    assert_eq!(cfg.hover_delay_ms, 150);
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
    let settle_at = rt
        .wake_deadline()
        .expect("the initial settle sample must be pending");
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

    // Advance 0.35s -> the rapid follow-up sample runs and refreshes telemetry; the one
    // settle sample is still pending and must not be rescheduled into a loop.
    advance(&mut rt, 0.35);
    assert!(sample_calls.load(Ordering::Relaxed) > before_samples);
    let settle_due = rt
        .wake_deadline()
        .expect("the one settle sample is still pending");
    assert!(
        (settle_due - settle_at).abs() < 0.02,
        "the rapid sample must leave the original settle sample untouched, got {settle_due:.3} vs {settle_at:.3}"
    );
    advance(&mut rt, SETTLE_SAMPLE_SECS);
    assert!(!rt.state.has_pending_telemetry_timer());
    assert_eq!(
        rt.wake_deadline(),
        None,
        "neither one-shot sample may schedule another sample"
    );
}

#[test]
fn settings_frameless_close_button_and_escape_invoke_close_handler_and_cancel_timers() {
    let (mut rt, _actions, _sample_calls) = make_settings_runtime();
    let close_count = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&close_count);
    rt.state.set_close_handler(Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    }));

    // Open on the Memory tab (one immediate sample + one pending settle), then click close.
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

#[test]
fn settings_version_is_current_in_both_appearances() {
    assert_eq!(APP_VERSION_LABEL, "1.3.0");
    for dark in [false, true] {
        let (mut rt, _actions, _samples) = make_settings_runtime_for_appearance(dark);
        rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
        rt.frame(1.0 / 60.0);
        assert!(
            has_text(&rt, "1.3.0"),
            "Settings must show the current version label"
        );
        assert!(
            !has_text(&rt, "1.0.0"),
            "the stale 1.0.0 version label must be gone"
        );
    }
}

#[test]
fn settings_tabs_follow_light_and_dark_appearance_without_overflow() {
    for dark in [false, true] {
        let palette = Palette::for_appearance(dark);
        let (mut rt, _actions, _samples) = make_settings_runtime_for_appearance(dark);
        rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
        rt.frame(1.0 / 60.0);

        let root = element(&rt, KEY_SETTINGS_ROOT);
        assert_eq!(root.rect, [0.0, 0.0, 720.0, 500.0]);
        assert_eq!(
            root.fill, palette.canvas_bg,
            "the Settings canvas must resolve from the system appearance"
        );
        let nav_pill = element(&rt, "settings-nav-active-pill");
        assert_eq!(
            nav_pill.fill, palette.accent,
            "the selected nav pill must use the one glacier accent"
        );

        for (tab, nav_key) in [
            (SettingsTab::General, KEY_SETTINGS_NAV_GENERAL),
            (SettingsTab::MediaAndCalendar, KEY_SETTINGS_NAV_MEDIA),
            (SettingsTab::MemoryAndPerformance, KEY_SETTINGS_NAV_MEMORY),
        ] {
            if rt.state.model().active_tab() != tab {
                click_key(&mut rt, nav_key);
            }
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.model().active_tab(), tab);
            assert!(
                rt.elements().iter().all(|e| e.blur == 0.0),
                "{tab:?} must stay on the single uber pass (zero blurs)"
            );
            for e in rt.elements() {
                let [x, y, w, h] = e.rect;
                if e.text.is_some() && w > 0.0 && h > 0.0 {
                    assert!(
                        x >= -0.5
                            && y >= -0.5
                            && x + w <= SETTINGS_WINDOW_SIZE.0 + 0.5
                            && y + h <= SETTINGS_WINDOW_SIZE.1 + 0.5,
                        "{tab:?} text {:?} overflows 720x500: rect={:?}",
                        e.text,
                        e.rect
                    );
                }
            }
        }
    }
}

#[test]
fn settings_reduce_motion_disables_the_motion_speed_row_without_hiding_it() {
    let (mut rt, _actions, _samples) = make_settings_runtime();
    rt.set_system_reduced_motion(true);
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);

    assert!(
        has_text(&rt, "Animation Speed"),
        "the motion-speed row must survive Reduce Motion"
    );
    assert!(
        has_text(&rt, "Locked"),
        "Reduce Motion must visibly disable the speed row"
    );
    assert!(
        has_text(&rt, "Reduce Motion is on"),
        "the row detail must explain why the control is disabled"
    );
    assert!(
        has_text(&rt, "1.0×"),
        "the persisted speed value stays visible while disabled"
    );
    for key in [
        "settings-motion-calm",
        "settings-motion-balanced",
        "settings-motion-snappy",
    ] {
        assert!(
            rt.presented(key).is_some(),
            "disabled motion detent {key} must still render"
        );
    }
}

#[test]
fn settings_media_and_calendar_error_states_are_visible_and_actionable() {
    let (mut rt, _actions, _samples) = make_settings_runtime();
    rt.update(|state, tx| {
        state
            .model_mut()
            .sync_media_helper(MediaHelperInfo::unavailable("health check failed", None));
        state.model_mut().sync_from_notch(
            AppConfig::default(),
            sample_displays(),
            CalendarAuthStatus::Denied,
            NotchPhase::WarmDormant,
        );
        state.open_on_tab(SettingsTab::MediaAndCalendar, tx);
    });
    rt.frame(1.0 / 60.0);

    assert!(has_text_containing(&rt, "Unavailable"));
    assert!(
        has_text(&rt, "Glance retries when audio starts again."),
        "the unavailable helper must explain recovery"
    );
    assert!(has_text(&rt, "Denied"));
    assert!(has_text(&rt, "Open Privacy Settings"));
    assert!(
        rt.presented(KEY_SETTINGS_CALENDAR_PRIVACY_BTN).is_some(),
        "denied calendar access must offer the privacy-settings action"
    );
}

#[test]
fn settings_keyboard_tab_focuses_a_visible_control() {
    let (mut rt, _actions, _samples) = make_settings_runtime();
    rt.update(|state, tx| state.open_on_tab(SettingsTab::General, tx));
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Tab,
        mods: Default::default(),
    });
    rt.frame(1.0 / 60.0);

    let focused = rt
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .expect("Tab must move keyboard focus onto a Settings control");
    assert_eq!(
        focused.key.as_deref(),
        Some(KEY_SETTINGS_CLOSE_BTN),
        "the first Tab stop is the close control in the drag header"
    );

    rt.key(rune::KeyEvent {
        key: rune::Key::Tab,
        mods: Default::default(),
    });
    rt.frame(1.0 / 60.0);
    let focused = rt
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .expect("Tab must continue into the sidebar");
    assert_eq!(
        focused.key.as_deref(),
        Some(KEY_SETTINGS_NAV_GENERAL),
        "the second Tab stop is the active Settings tab"
    );
}

#[test]
fn settings_lazily_recreated_runtime_keeps_one_immediate_and_one_settle_per_open() {
    // The native Settings app is closed for good on each close and recreated from
    // `SettingsWindowState::default` on the next open (#43). This locks the #42 contract onto
    // that fresh-state path: the first open arms exactly one immediate sample and one settle,
    // the host's show notification for the same open adds neither, and the settle leaves no
    // timer behind.
    let (mut first, _actions, first_samples) = make_settings_runtime();
    first.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    first.frame(1.0 / 60.0);
    assert_eq!(first_samples.load(Ordering::Relaxed), 1);
    advance(&mut first, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(first_samples.load(Ordering::Relaxed), 2);
    assert!(!first.state.has_pending_telemetry_timer());
    first.update(on_close);
    first.update(|state, tx| on_visibility(state, false, tx));
    first.frame(1.0 / 60.0);
    drop(first);

    let (mut second, _actions, second_samples) = make_settings_runtime();
    second.update(|state, tx| state.open_on_tab(SettingsTab::MemoryAndPerformance, tx));
    second.frame(1.0 / 60.0);
    assert_eq!(
        second_samples.load(Ordering::Relaxed),
        1,
        "a fresh recreated runtime takes exactly one immediate sample"
    );
    assert!(
        second.state.is_measuring(),
        "the recreated open withholds the first-paint sample behind Measuring…"
    );
    let settle_due = second
        .wake_deadline()
        .expect("the recreated open arms exactly one settle");
    second.update(|state, tx| on_visibility(state, true, tx));
    second.frame(1.0 / 60.0);
    assert_eq!(
        second_samples.load(Ordering::Relaxed),
        1,
        "the host's show notification for the same open adds no sample"
    );
    assert_eq!(
        second.wake_deadline(),
        Some(settle_due),
        "the host's show notification does not re-arm the settle"
    );
    advance(&mut second, SETTLE_SAMPLE_SECS + 0.2);
    assert_eq!(
        second_samples.load(Ordering::Relaxed),
        2,
        "the recreated open takes exactly one settle sample"
    );
    assert!(!second.state.has_pending_telemetry_timer());
    assert!(!second.state.is_measuring());
    assert_eq!(second.state.displayed_current_mb(), Some(17.0));
    assert!(has_text(&second, "17.0 MB"));
    assert_eq!(second.wake_deadline(), None);
    advance(&mut second, 3.0);
    assert_eq!(
        second_samples.load(Ordering::Relaxed),
        2,
        "no periodic telemetry timer returns after the recreate"
    );
}
