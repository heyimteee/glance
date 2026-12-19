use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use glance_core::calendar::CalendarAuthStatus;
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchPhase, SurfaceState};
use glance_core::media_adapter::{MediaHelperInfo, MediaHelperStatus};
use glance_core::motion::MotionSpeedTier;
use glance_core::platform::SettingsTab;
use glance_core::settings::{
    CalendarCallToAction, MEMORY_REFRESH_SECS, OVER_BUDGET_LABEL, SettingsAction,
    SettingsLightUsage, SettingsSession, StatusTone, calendar_presentation, display_selection,
    media_helper_presentation, memory_presentation, motion_presentation, tab_header, tab_index,
    unaccounted_delta_text,
};
use glance_core::telemetry::MemoryTelemetry;

const MIB: u64 = 1024 * 1024;

fn displays() -> Vec<DisplayGeometry> {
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
            visible_frame: Rect::new(1512.0, 45.0, 2560.0, 1395.0),
            scale: 2.0,
            safe_area_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            is_primary: false,
        },
    ]
}

fn telemetry(phase: NotchPhase, seq: u64, footprint_mb: u64) -> MemoryTelemetry {
    let footprint_bytes = footprint_mb * MIB;
    MemoryTelemetry {
        footprint_bytes,
        footprint_peak_bytes: 42 * MIB,
        resident_bytes: 52 * MIB,
        cpu_pct: 0.02,
        open_fds: 17,
        heap_live_bytes: 6 * MIB,
        artwork_bytes: 123_904,
        shelf_thumbnail_bytes: 147_456,
        gpu_driver_bytes: 2 * MIB,
        unaccounted_bytes: Some((footprint_bytes - 6 * MIB) as i64),
        phase,
        sample_seq: seq,
    }
}

fn sampled_session() -> (
    SettingsSession,
    Arc<AtomicU64>,
    Arc<Mutex<Vec<SettingsAction>>>,
) {
    let samples = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&samples);
    let actions = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&actions);
    let mut session = SettingsSession::new(AppConfig::default())
        .with_action_sink(Arc::new(move |action| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(action);
            }
        }))
        .with_telemetry_sampler(Arc::new(move |phase, seq| {
            counter.fetch_add(1, Ordering::Relaxed);
            telemetry(phase, seq, 17)
        }));
    session.model_mut().sync_from_notch(
        AppConfig::default(),
        displays(),
        CalendarAuthStatus::Authorized,
        NotchPhase::CompactPill,
    );
    (session, samples, actions)
}

// REG-110: a warm duplicate show must not take a second immediate sample or re-arm the settle.
#[test]
fn reg_110_warm_duplicate_show_does_not_resample_or_rearm() {
    let (mut session, samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        1,
        "the open takes exactly one immediate sample"
    );
    assert!(session.is_measuring(), "the open withholds the first paint");
    assert_eq!(
        session.next_deadline(),
        Some(2.5),
        "the settle is armed at 2.5 s"
    );

    // A warm show of an already-visible window is the #42 path: `on_visibility(true)` used to
    // call the open sampler again, producing a second immediate sample, a new settle deadline
    // and a Measuring flash.
    session.handle_visibility(true, 1.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        1,
        "a duplicate warm show must not sample again"
    );
    assert_eq!(
        session.next_deadline(),
        Some(2.5),
        "a duplicate warm show must not move the settle deadline"
    );
    assert!(session.is_measuring(), "the first paint stays withheld");

    assert!(session.poll(2.5), "the single settle sample lands");
    let settled = session.displayed_current_mb().expect("settled footprint");
    assert!((settled - 17.0).abs() < 0.01);
    assert_eq!(samples.load(Ordering::Relaxed), 2);
}

#[test]
fn memory_refresh_is_five_seconds_and_entry_and_refresh_are_immediate() {
    assert!(
        (MEMORY_REFRESH_SECS - 5.0).abs() < 1e-9,
        "the visible Memory heartbeat is 5 s, got {MEMORY_REFRESH_SECS}"
    );
    let (mut session, samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::MediaAndCalendar, 0.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        0,
        "a non-Memory pane does not sample"
    );
    session.select_tab(SettingsTab::MemoryAndPerformance, 10.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        0,
        "the sample is queued, not taken on the caller thread"
    );
    assert_eq!(
        session.next_deadline(),
        Some(10.0),
        "entering Memory arms the sample immediately"
    );
    assert!(session.poll(10.0));
    assert_eq!(samples.load(Ordering::Relaxed), 1);
    assert!(session.refresh_telemetry());
    assert_eq!(
        samples.load(Ordering::Relaxed),
        2,
        "Refresh samples immediately"
    );
    session.enable_auto_refresh(10.0);
    assert!(session.has_pending_telemetry_timer());
    assert!(session.poll(12.5), "the settle sample still fires");
    let next = session.next_deadline().expect("heartbeat stays armed");
    assert!(
        (next - (10.0 + MEMORY_REFRESH_SECS)).abs() < 1e-9,
        "the heartbeat is 5 s after the pane was enabled, got {next}"
    );
}

#[test]
fn opening_memory_samples_once_settles_once_and_refreshes_on_the_heartbeat() {
    let (mut session, samples, _) = sampled_session();
    assert_eq!(session.next_deadline(), None);
    assert_eq!(samples.load(Ordering::Relaxed), 0);

    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert_eq!(samples.load(Ordering::Relaxed), 1, "one immediate sample");
    assert!(session.is_measuring(), "the first-paint value is withheld");
    assert_eq!(session.displayed_current_mb(), None);
    assert!(session.has_pending_telemetry_timer());
    let first = session.next_deadline().expect("a timer is armed");
    assert!(
        (first - 2.5).abs() < 1e-9,
        "a background open arms only the settle sample, got {first}"
    );
    session.enable_auto_refresh(0.0);
    let first = session.next_deadline().expect("a timer is armed");
    assert!(
        (first - 2.5).abs() < 1e-9,
        "the settle sample is still the next deadline, got {first}"
    );

    assert!(!session.poll(2.49), "nothing fires before the deadline");
    assert_eq!(samples.load(Ordering::Relaxed), 1);

    assert!(session.poll(2.5), "the settle sample fires");
    assert_eq!(samples.load(Ordering::Relaxed), 2);
    assert!(!session.is_measuring());
    assert_eq!(session.displayed_current_mb(), Some(17.0));
    assert!(!session.has_pending_telemetry_timer());
    let next = session
        .next_deadline()
        .expect("visible refresh stays armed");
    assert!(
        (next - MEMORY_REFRESH_SECS).abs() < 1e-9,
        "the heartbeat is the next deadline, got {next}"
    );

    assert!(session.poll(MEMORY_REFRESH_SECS));
    assert_eq!(samples.load(Ordering::Relaxed), 3);

    session.handle_close();
    assert_eq!(session.next_deadline(), None, "no timer survives close");
    assert!(!session.poll(50.0));
    assert_eq!(samples.load(Ordering::Relaxed), 3);
}

#[test]
fn leaving_memory_cancels_every_timer_and_returning_samples_immediately() {
    let (mut session, samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert_eq!(samples.load(Ordering::Relaxed), 1);

    session.select_tab(SettingsTab::MediaAndCalendar, 0.4);
    assert_eq!(session.next_deadline(), None);
    assert!(!session.has_pending_telemetry_timer());

    session.poll(5.0);
    assert_eq!(samples.load(Ordering::Relaxed), 1, "no hidden sampling");

    session.select_tab(SettingsTab::MemoryAndPerformance, 6.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        1,
        "no sync sample on switch"
    );
    assert!(
        !session.is_measuring(),
        "the switch does not withhold the value"
    );
    assert!(session.poll(6.0), "the switch's immediate sample fires");
    assert_eq!(samples.load(Ordering::Relaxed), 2);
    assert!(session.poll(8.5));
    assert_eq!(samples.load(Ordering::Relaxed), 3);
    assert!(!session.is_measuring(), "the settle sample is shown");
    assert_eq!(session.displayed_current_mb(), Some(17.0));
}

#[test]
fn refresh_and_trim_park_show_their_immediate_sample_and_only_trim_arms_the_rapid_followup() {
    let (mut session, samples, actions) = sampled_session();
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert!(session.is_measuring());
    assert!(session.poll(2.5));
    assert_eq!(samples.load(Ordering::Relaxed), 2);

    assert!(session.refresh_telemetry());
    assert_eq!(samples.load(Ordering::Relaxed), 3);
    assert!(!session.is_measuring());
    assert!(
        !session.has_pending_telemetry_timer(),
        "refresh adds no one-shot timer of its own"
    );

    assert!(session.trigger_force_deep_dormant(3.6));
    assert_eq!(samples.load(Ordering::Relaxed), 4);
    assert_eq!(
        actions.lock().expect("actions").last(),
        Some(&SettingsAction::ForceDeepDormant)
    );
    assert!(session.has_pending_telemetry_timer());
    let deadline = session.next_deadline().expect("rapid follow-up");
    assert!((deadline - 3.9).abs() < 1e-9, "rapid sample at +300 ms");

    assert!(session.poll(3.9));
    assert_eq!(samples.load(Ordering::Relaxed), 5);
    assert!(!session.has_pending_telemetry_timer());
}

#[test]
fn unaccounted_delta_is_measured_from_the_first_sample_after_open() {
    let seq = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&seq);
    let mut session = SettingsSession::new(AppConfig::default()).with_telemetry_sampler(Arc::new(
        move |phase, _| {
            let seq = counter.fetch_add(1, Ordering::Relaxed) + 1;
            let mut sample = telemetry(phase, seq, 17);
            sample.unaccounted_bytes = Some(1_000 + seq as i64 * 1024);
            sample
        },
    ));
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert_eq!(session.unaccounted_delta_bytes(), 0);
    assert!(session.poll(2.5), "the settle sample sets the baseline");
    assert_eq!(session.unaccounted_delta_bytes(), 0);
    session.refresh_telemetry();
    assert_eq!(session.unaccounted_delta_bytes(), 1024);
}

#[test]
fn calendar_access_persists_the_enabled_preference_then_requests_permission() {
    let config = AppConfig::default();
    let mut session = SettingsSession::new(config.clone());
    session.model_mut().sync_from_notch(
        config,
        displays(),
        CalendarAuthStatus::NotDetermined,
        NotchPhase::WarmDormant,
    );
    let sink_actions = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&sink_actions);
    session.set_action_sink(Arc::new(move |action| {
        if let Ok(mut guard) = sink.lock() {
            guard.push(action);
        }
    }));

    assert!(session.request_calendar_access());
    let captured = sink_actions.lock().expect("actions");
    assert_eq!(captured.len(), 2);
    assert!(
        matches!(&captured[0], SettingsAction::ConfigChanged(cfg) if cfg.calendar_enabled),
        "the now-enabled preference is persisted first"
    );
    assert_eq!(captured[1], SettingsAction::RequestCalendarAccess);
    assert!(session.model().config().calendar_enabled);
}

fn auth_session(auth: CalendarAuthStatus) -> SettingsSession {
    let config = AppConfig {
        calendar_enabled: !matches!(auth, CalendarAuthStatus::Disabled),
        ..AppConfig::default()
    };
    let mut session = SettingsSession::new(config.clone());
    session
        .model_mut()
        .sync_from_notch(config, displays(), auth, NotchPhase::CompactPill);
    session
}

#[test]
fn calendar_presentation_keeps_each_existing_cta_and_note() {
    let not_determined = calendar_presentation(CalendarAuthStatus::NotDetermined);
    assert_eq!(not_determined.status_label, "Not Determined");
    assert_eq!(not_determined.tone, StatusTone::Sand);
    assert_eq!(
        not_determined.call_to_action,
        CalendarCallToAction::RequestAccess
    );
    assert_eq!(not_determined.call_to_action_label, "Request Access");

    let denied = calendar_presentation(CalendarAuthStatus::Denied);
    assert_eq!(denied.tone, StatusTone::Clay);
    assert_eq!(
        denied.call_to_action,
        CalendarCallToAction::OpenPrivacySettings
    );
    assert_eq!(
        denied.note,
        "Enable Calendar access in System Settings to restore it."
    );

    let authorized = calendar_presentation(CalendarAuthStatus::Authorized);
    assert_eq!(authorized.status_label, "Authorized");
    assert_eq!(authorized.tone, StatusTone::Sage);
    assert_eq!(
        authorized.note,
        "Reads the local calendar only; no network."
    );

    let disabled = calendar_presentation(CalendarAuthStatus::Disabled);
    assert_eq!(disabled.status_label, "Unloaded");
    assert_eq!(disabled.call_to_action, CalendarCallToAction::Hidden);
}

#[test]
fn media_helper_presentation_formats_every_lazy_state() {
    let disabled = media_helper_presentation(&MediaHelperInfo::disabled());
    assert_eq!(disabled.status_label, "Off");
    assert_eq!(disabled.tone, StatusTone::Neutral);

    let active = media_helper_presentation(&MediaHelperInfo::active(126 * 1024));
    assert_eq!(active.status_label, "Active");
    assert_eq!(active.detail.as_deref(), Some("Active · 126 KB helper"));
    assert_eq!(active.tone, StatusTone::Sage);

    let unavailable = media_helper_presentation(&MediaHelperInfo {
        status: MediaHelperStatus::Unavailable,
        memory_bytes: None,
        detail: Some(String::from("adapter crashed")),
    });
    assert_eq!(unavailable.status_label, "Unavailable");
    assert_eq!(
        unavailable.detail.as_deref(),
        Some("Unavailable · adapter crashed")
    );
    assert_eq!(unavailable.tone, StatusTone::Clay);
}

#[test]
fn display_selection_lists_primary_then_connected_displays_and_tracks_the_choice() {
    let mut session = auth_session(CalendarAuthStatus::Authorized);
    let selection = display_selection(session.model());
    assert_eq!(
        selection
            .options
            .iter()
            .map(|option| option.label.as_str())
            .collect::<Vec<_>>(),
        [
            "Primary (Auto)",
            "Built-in Liquid Retina XDR",
            "Studio Display"
        ]
    );
    assert_eq!(selection.selected_index, 0);

    session
        .model_mut()
        .select_display(Some("UUID-STUDIO-27".into()));
    assert_eq!(display_selection(session.model()).selected_index, 2);
    session.model_mut().select_display(None);
    assert_eq!(display_selection(session.model()).selected_index, 0);
}

#[test]
fn peak_since_open_tracks_every_sample_and_settled_is_the_settle_sample() {
    let sequence = Arc::new(Mutex::new(vec![40_u64, 44, 41]));
    let mut session = SettingsSession::new(AppConfig::default()).with_telemetry_sampler(Arc::new(
        move |phase, seq| {
            let mb = sequence.lock().expect("sequence lock").remove(0);
            telemetry(phase, seq, mb)
        },
    ));
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    let open = memory_presentation(&session);
    assert_eq!(open.peak, "40.0 MB", "the open-time sample is included");
    assert_eq!(open.settled, "—", "no settle sample yet");

    session.refresh_telemetry();
    assert_eq!(memory_presentation(&session).peak, "44.0 MB");

    session.poll(2.5);
    let settled = memory_presentation(&session);
    assert_eq!(settled.peak, "44.0 MB", "the high-water is retained");
    assert_eq!(settled.settled, "41.0 MB", "settled is the 2.5 s sample");
}

// REG-078: see docs/regressions.md
#[test]
fn pane_switch_samples_immediately_and_keeps_the_settle_sample() {
    let sequence = Arc::new(Mutex::new(vec![44_u64, 41]));
    let mut session = SettingsSession::new(AppConfig::default()).with_telemetry_sampler(Arc::new(
        move |phase, seq| {
            let mb = sequence.lock().expect("sequence lock").remove(0);
            telemetry(phase, seq, mb)
        },
    ));
    session.open_on_tab(SettingsTab::General, 0.0);
    session.select_tab(SettingsTab::MemoryAndPerformance, 1.0);
    session.enable_auto_refresh(1.0);
    assert!(
        !session.is_measuring(),
        "a switch no longer withholds the first sample"
    );
    assert_eq!(memory_presentation(&session).peak, "0.0 MB");

    assert!(session.poll(1.0), "the pane switch samples immediately");
    let after_switch = memory_presentation(&session);
    assert_eq!(
        after_switch.peak, "44.0 MB",
        "the immediate sample is counted"
    );
    assert_eq!(after_switch.settled, "—");

    assert!(session.poll(3.5), "the settle sample fires");
    let settled = memory_presentation(&session);
    assert_eq!(settled.peak, "44.0 MB", "the high-water is retained");
    assert_eq!(settled.settled, "41.0 MB");
}

// REG-071: see docs/regressions.md
#[test]
fn presampled_switch_skips_the_entry_sample_and_settles() {
    let (mut session, samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::General, 0.0);
    session.select_tab_presampled(SettingsTab::MemoryAndPerformance, 1.0);
    assert_eq!(
        samples.load(Ordering::Relaxed),
        0,
        "the pre-displayed values already populated the pane"
    );
    assert_eq!(
        session.next_deadline(),
        Some(3.5),
        "only the settle sample is armed"
    );
    assert!(session.poll(3.5));
    assert_eq!(samples.load(Ordering::Relaxed), 1);
    assert!(!session.is_measuring());
}

// REG-071, REG-078: see docs/regressions.md
#[test]
fn pane_switch_uses_the_light_entry_sample_and_full_settle() {
    let full = Arc::new(AtomicU64::new(0));
    let light = Arc::new(AtomicU64::new(0));
    let full_counter = Arc::clone(&full);
    let light_counter = Arc::clone(&light);
    let mut session = SettingsSession::new(AppConfig::default())
        .with_telemetry_sampler(Arc::new(move |phase, seq| {
            full_counter.fetch_add(1, Ordering::Relaxed);
            telemetry(phase, seq, 17)
        }))
        .with_light_sampler(Arc::new(move || {
            light_counter.fetch_add(1, Ordering::Relaxed);
            SettingsLightUsage {
                footprint_bytes: 18 * MIB,
                footprint_peak_bytes: 42 * MIB,
                resident_bytes: 52 * MIB,
                cpu_pct: 0.02,
                open_fds: 17,
            }
        }));
    session.open_on_tab(SettingsTab::General, 0.0);
    session.select_tab(SettingsTab::MemoryAndPerformance, 1.0);
    session.enable_auto_refresh(1.0);
    assert!(session.poll(1.0), "the switch fires the cheap entry sample");
    assert_eq!(light.load(Ordering::Relaxed), 1);
    assert_eq!(
        full.load(Ordering::Relaxed),
        0,
        "no procwatch on the switch"
    );
    assert_eq!(session.model().telemetry().footprint_mb(), 18.0);
    assert!(session.poll(3.5), "the settle sample is full");
    assert_eq!(full.load(Ordering::Relaxed), 1);
    assert!(!session.is_measuring());
}

// REG-111: see docs/regressions.md
#[test]
fn memory_presentation_withholds_the_peak_until_settled_and_separates_the_gpu_pool() {
    let (mut session, _samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    let measuring = memory_presentation(&session);
    assert_eq!(measuring.footprint_label, "Measuring…");
    assert!(measuring.measuring);
    assert_eq!(measuring.ratio, 0.0);
    assert_eq!(
        measuring.settled_note,
        "First-paint peak excluded · settles in 2.5 s"
    );

    session.poll(2.5);
    let settled = memory_presentation(&session);
    assert_eq!(settled.footprint_label, "17.0 MB");
    assert_eq!(measuring.resident_rss_label, "52.0 MB");
    assert_eq!(settled.resident_rss_label, "52.0 MB");
    assert!(!settled.measuring);
    assert_eq!(settled.phase_label, "Notch: Compact Pill");
    assert_eq!(settled.ceiling_label, "Budget ≤ 55 MB");
    assert_eq!(settled.peak, "17.0 MB");
    assert_eq!(settled.settled, "17.0 MB");
    assert_eq!(
        settled.peak_tooltip,
        "Session peak since this Settings window opened: 17.0 MB · lifetime high-water since launch: 42.0 MB — includes one-time launch graphics"
    );
    assert_eq!(settled.open_files, "17");
    assert_eq!(settled.subsystems.len(), 5);
    assert_eq!(settled.subsystems[3].label, "OS & Metal Runtime");
    assert_eq!(settled.subsystems[3].value, "9.0 MB");
    assert_eq!(settled.subsystems[4].label, "GPU Driver Pool");
    assert_eq!(settled.subsystems[4].value, "2.0 MB");
    assert!(settled.subsystems[4].primary_value);
    assert!(
        settled.ledger[2].active,
        "Compact Pill is the active budget"
    );
    assert!(!settled.ledger[0].active);
}

#[test]
fn tab_headers_and_motion_labels_match_the_native_design() {
    assert_eq!(tab_index(SettingsTab::General), 0);
    assert_eq!(tab_header(SettingsTab::General).0, "General");
    assert_eq!(
        tab_header(SettingsTab::MediaAndCalendar).1,
        "Event-driven playback and an on-demand calendar"
    );
    assert_eq!(
        tab_header(SettingsTab::MemoryAndPerformance).0,
        "Memory & Performance"
    );

    let session = auth_session(CalendarAuthStatus::Authorized);
    let balanced = motion_presentation(session.model(), false);
    assert_eq!(balanced.tier, MotionSpeedTier::Balanced);
    assert_eq!(balanced.speed_label, "1.0×");
    assert_eq!(balanced.caption, "Overlay animation speed");
    let reduced = motion_presentation(session.model(), true);
    assert_eq!(reduced.caption, "Reduce Motion is on");
}

// REG-075: see docs/regressions.md
#[test]
fn visible_refresh_uses_the_cheap_light_sampler_between_full_samples() {
    let full = Arc::new(AtomicU64::new(0));
    let light = Arc::new(AtomicU64::new(0));
    let full_counter = Arc::clone(&full);
    let light_counter = Arc::clone(&light);
    let mut session = SettingsSession::new(AppConfig::default())
        .with_telemetry_sampler(Arc::new(move |phase, seq| {
            full_counter.fetch_add(1, Ordering::Relaxed);
            telemetry(phase, seq, 17)
        }))
        .with_light_sampler(Arc::new(move || {
            light_counter.fetch_add(1, Ordering::Relaxed);
            SettingsLightUsage {
                footprint_bytes: 18 * MIB,
                footprint_peak_bytes: 42 * MIB,
                resident_bytes: 52 * MIB,
                cpu_pct: 0.02,
                open_fds: 17,
            }
        }));
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    session.enable_auto_refresh(0.0);
    assert_eq!(full.load(Ordering::Relaxed), 1, "open takes a full sample");
    assert_eq!(light.load(Ordering::Relaxed), 0);

    assert!(session.poll(2.5));
    assert_eq!(full.load(Ordering::Relaxed), 2, "the settle sample is full");
    assert_eq!(light.load(Ordering::Relaxed), 0);
    assert!(!session.is_measuring());

    assert!(session.poll(MEMORY_REFRESH_SECS));
    assert_eq!(full.load(Ordering::Relaxed), 2, "the heartbeat is cheap");
    assert_eq!(light.load(Ordering::Relaxed), 1);
    assert_eq!(session.model().telemetry().footprint_mb(), 18.0);
}

#[test]
fn an_inactive_window_stops_the_visible_refresh_but_keeps_the_settle_sample() {
    let (mut session, samples, _) = sampled_session();
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    assert_eq!(samples.load(Ordering::Relaxed), 1);
    assert_eq!(session.next_deadline(), Some(2.5));
    assert!(!session.poll_with_auto(1.0, false));
    assert_eq!(
        samples.load(Ordering::Relaxed),
        1,
        "no procwatch sample while the window is not key"
    );

    assert!(session.poll_with_auto(2.5, false));
    assert_eq!(
        samples.load(Ordering::Relaxed),
        2,
        "the settle sample still fires"
    );
    assert_eq!(session.next_deadline(), None);

    session.enable_auto_refresh(3.0);
    let next = 3.0 + MEMORY_REFRESH_SECS;
    assert_eq!(session.next_deadline(), Some(next));
    assert!(session.poll_with_auto(next, true));
    assert_eq!(samples.load(Ordering::Relaxed), 3);
}

#[test]
fn over_budget_memory_flags_health_and_the_narrow_delta_copy_stays_short() {
    let mut session = SettingsSession::new(AppConfig::default())
        .with_telemetry_sampler(Arc::new(move |phase, seq| telemetry(phase, seq, 173)));
    session.open_on_tab(SettingsTab::MemoryAndPerformance, 0.0);
    session.refresh_telemetry();
    let memory = memory_presentation(&session);
    assert_eq!(
        memory.health,
        glance_core::telemetry::BudgetHealth::OverBudget
    );
    assert!(memory.ratio >= 1.0);
    assert_eq!(OVER_BUDGET_LABEL, "Over 55 MB budget");
    assert_eq!(
        unaccounted_delta_text(104_813, false),
        "Unaccounted Δ +104813 KB since open · growth is the leak signal."
    );
    assert_eq!(
        unaccounted_delta_text(104_813, true),
        "Unaccounted +102 MB since open"
    );
}

#[test]
fn preview_motion_uses_the_shared_motion_spec_at_the_selected_speed() {
    // Expected values are the shipped MotionSpec durations (notch enter 0.36 s + exit 0.24 s),
    // divided by the persisted speed multiplier; Reduce Motion uses the short feedback token.
    let mut session = SettingsSession::new(AppConfig::default());
    assert!((session.preview_motion_duration(false) - 0.60).abs() < 1e-6);
    assert!(
        (session.preview_motion_duration(true)
            - f64::from(glance_core::motion::REDUCED_MOTION_FEEDBACK_SECS))
        .abs()
            < 1e-6
    );

    assert!(session.set_motion_speed_tier(MotionSpeedTier::Calm));
    assert!((session.preview_motion_duration(false) - 1.20).abs() < 1e-6);
    assert!(session.set_motion_speed_tier(MotionSpeedTier::Snappy));
    assert!((session.preview_motion_duration(false) - 0.30).abs() < 1e-6);
}

// REG-067: see docs/regressions.md
#[test]
fn a_preview_collapse_and_a_stale_sample_keep_the_live_phase_label() {
    let mut session = SettingsSession::new(AppConfig::default());
    let config = AppConfig::default();
    assert!(session.model_mut().sync_from_notch(
        config.clone(),
        Vec::new(),
        CalendarAuthStatus::NotDetermined,
        NotchPhase::ExpandedNotch,
    ));
    session.preview_notch();
    assert_eq!(session.model().notch_phase(), NotchPhase::ExpandedNotch);
    assert_eq!(memory_presentation(&session).phase_label, "Notch: Expanded");

    // The real notch collapses after the preview; the host relays the real phase.
    assert!(session.model_mut().sync_from_notch(
        config,
        Vec::new(),
        CalendarAuthStatus::NotDetermined,
        NotchPhase::WarmDormant,
    ));
    assert_eq!(session.model().notch_phase(), NotchPhase::WarmDormant);
    assert_eq!(
        memory_presentation(&session).phase_label,
        "Notch: Warm Dormant"
    );

    // A telemetry sample captured while the preview was expanded may land after the collapse;
    // it must not roll the authoritative live phase back to Expanded.
    session
        .model_mut()
        .update_telemetry(telemetry(NotchPhase::ExpandedNotch, 1, 17));
    assert_eq!(session.model().notch_phase(), NotchPhase::WarmDormant);
    assert_eq!(
        memory_presentation(&session).phase_label,
        "Notch: Warm Dormant"
    );
}

// REG-070, REG-081: see docs/regressions.md
#[test]
fn deferred_open_plans_a_full_sample_without_sampling_on_the_caller() {
    use glance_core::settings::TelemetryPlan;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let mut session = SettingsSession::default();
    session.set_telemetry_sampler({
        let calls = calls.clone();
        std::sync::Arc::new(move |phase, seq| {
            calls.fetch_add(1, Ordering::Relaxed);
            glance_core::telemetry::MemoryTelemetry {
                phase,
                sample_seq: seq,
                ..glance_core::telemetry::MemoryTelemetry::default()
            }
        })
    });
    session.set_light_sampler(std::sync::Arc::new(|| {
        glance_core::settings::SettingsLightUsage::default()
    }));
    session.open_on_tab_deferred(SettingsTab::MemoryAndPerformance, 1.0);
    assert_eq!(calls.load(Ordering::Relaxed), 0, "open must not sample");
    assert_eq!(session.telemetry_due(1.0, true), Some(TelemetryPlan::Full));
    assert_eq!(calls.load(Ordering::Relaxed), 0, "planning must not sample");
    let _ = session.apply_full_sample(glance_core::telemetry::MemoryTelemetry {
        footprint_bytes: 1,
        ..glance_core::telemetry::MemoryTelemetry::default()
    });
    assert_eq!(session.telemetry_due(1.0, true), None);
    // Entering another pane cancels whatever the Memory pane had scheduled.
    session.select_tab(SettingsTab::General, 2.0);
    assert_eq!(session.telemetry_due(10.0, true), None);
}

#[test]
fn surface_state_drives_the_budget_ledger_and_phase_label() {
    let mut session = SettingsSession::new(AppConfig::default());
    let ctx = (
        AppConfig::default(),
        displays(),
        CalendarAuthStatus::NotDetermined,
    );
    assert!(session.model_mut().sync_from_notch_with_surface(
        ctx.0.clone(),
        ctx.1.clone(),
        ctx.2,
        NotchPhase::WarmDormant,
        SurfaceState::Released,
    ));
    let released = memory_presentation(&session);
    assert_eq!(
        released.phase_label, "Notch: Warm Dormant · GPU released",
        "a released surface must be visible in the phase label"
    );
    assert!(
        released.ledger[0].active,
        "a released surface uses the Deep budget even in WarmDormant"
    );
    assert!(!released.ledger[1].active);
    assert_eq!(session.model().surface_state(), SurfaceState::Released);

    assert!(session.model_mut().sync_from_notch_with_surface(
        ctx.0.clone(),
        ctx.1.clone(),
        ctx.2,
        NotchPhase::WarmDormant,
        SurfaceState::Live,
    ));
    let live = memory_presentation(&session);
    assert_eq!(live.phase_label, "Notch: Warm Dormant");
    assert!(live.ledger[1].active);
    assert!(!live.ledger[0].active);

    assert!(session.model_mut().sync_from_notch_with_surface(
        ctx.0.clone(),
        ctx.1.clone(),
        ctx.2,
        NotchPhase::DeepDormant,
        SurfaceState::Prewarmed,
    ));
    let prewarmed = memory_presentation(&session);
    assert_eq!(
        prewarmed.phase_label,
        "Notch: Deep Dormant · surface prewarmed"
    );
    assert!(
        prewarmed.ledger[1].active,
        "a prewarmed hidden surface uses the Warm budget"
    );

    assert!(session.model_mut().sync_from_notch_with_surface(
        ctx.0,
        ctx.1.clone(),
        ctx.2,
        NotchPhase::ExpandedNotch,
        SurfaceState::Live,
    ));
    let expanded = memory_presentation(&session);
    assert_eq!(expanded.phase_label, "Notch: Expanded");
    assert!(expanded.ledger[3].active);

    // Surface-only synchronization bumps the revision once and is idempotent.
    let before = session.model().revision();
    assert!(!session.model_mut().sync_surface_state(SurfaceState::Live));
    assert_eq!(session.model().revision(), before);
    assert!(
        session
            .model_mut()
            .sync_surface_state(SurfaceState::Released)
    );
    assert_eq!(session.model().surface_state(), SurfaceState::Released);
    assert_eq!(session.model().revision(), before + 1);
    assert_eq!(
        memory_presentation(&session).phase_label,
        "Notch: Expanded · GPU released"
    );

    // A telemetry sample carrying an old phase must not change the explicit surface tier.
    session
        .model_mut()
        .update_telemetry(telemetry(NotchPhase::WarmDormant, 7, 17));
    assert_eq!(session.model().surface_state(), SurfaceState::Released);
    assert_eq!(session.model().notch_phase(), NotchPhase::ExpandedNotch);
}
