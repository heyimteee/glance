use glance_core::battery::{
    BatteryAccent, BatteryAlertKind, BatterySnapshot, DEFAULT_BATTERY_ALERT_DURATION,
    LOW_BATTERY_THRESHOLD_PCT,
};
use glance_core::display::{DisplayGeometry, NotchDimensions, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession};
use glance_core::platform::{
    FakePlatform, OverlayInputMode, PlatformCommand, PlatformEvent, TimerKind,
};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn snap(
    level_pct: u8,
    is_plugged: bool,
    is_charging: bool,
    is_low_power: bool,
    minutes_to_full: Option<u32>,
) -> BatterySnapshot {
    BatterySnapshot::new(
        level_pct,
        is_plugged,
        is_charging,
        is_low_power,
        minutes_to_full,
    )
}

// REG-141: see docs/regressions.md
#[test]
fn initial_battery_snapshot_never_falsely_alerts_even_when_low_or_plugged() {
    for initial in [
        snap(82, true, true, false, Some(42)),
        snap(15, false, false, false, None),
        snap(64, false, false, true, None),
    ] {
        let mut session = NotchSession::start(
            NotchConfig::default(),
            FakePlatform::new(vec![macbook_display()]),
        );
        session.platform_mut().clear_commands();

        session.dispatch(PlatformEvent::BatteryUpdated(Some(initial)));

        assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
        assert_eq!(session.machine().battery().snapshot(), Some(initial));
        assert_eq!(session.machine().battery().active_alert(), None);
        assert!(!session.machine().has_live_activity());
        assert!(
            session
                .platform()
                .pending_timer(TimerKind::BatteryAlertDismiss)
                .is_none(),
            "startup snapshot must never schedule a battery alert dismiss timer"
        );
        assert!(
            session.platform().commands().is_empty(),
            "startup snapshot must not wake overlay: {:?}",
            session.platform().commands()
        );
    }
}

#[test]
fn plugging_in_wakes_deep_dormant_into_compact_battery_pill_and_auto_dismisses_to_warm_dormant() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    // Seed initial unplugged state at 75%.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        75, false, false, false, None,
    ))));
    // Park into DeepDormant.
    let deep = session
        .platform_mut()
        .fire_timer(TimerKind::DeepDormant)
        .expect("enter deep dormant");
    session.dispatch(deep);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    session.platform_mut().clear_commands();

    // Plug charger in -> wakes DeepDormant into CompactPill with PluggedIn alert.
    let plugged = snap(75, true, true, false, Some(45));
    session.dispatch(PlatformEvent::BatteryUpdated(Some(plugged)));

    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::PluggedIn)
    );
    assert_eq!(session.machine().battery().snapshot(), Some(plugged));
    assert_eq!(plugged.accent(), BatteryAccent::Charging);
    assert!(session.platform().overlay_visible());
    assert!(!session.platform().gpu_parked());
    assert!(session.platform().passive_edge_monitor_enabled());
    assert_eq!(session.platform().overlay_input(), OverlayInputMode::None);
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::compact_battery_pill_canvas_size())
    );

    let (_, delay) = session
        .platform()
        .pending_timer(TimerKind::BatteryAlertDismiss)
        .expect("plug-in alert must schedule one-shot dismiss timer");
    assert_eq!(delay, DEFAULT_BATTERY_ALERT_DURATION);
    assert_eq!(session.platform().pending_timers().len(), 1);

    // Dismiss timer fires -> returns cleanly to WarmDormant and arms DeepDormant.
    session.platform_mut().clear_commands();
    let dismiss = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("fire battery alert dismiss timer");
    session.dispatch(dismiss);

    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().battery().active_alert(), None);
    assert!(!session.platform().overlay_visible());
    assert!(session.platform().passive_edge_monitor_enabled());
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::EnterWarmDormant)
    );
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::DeepDormant)
            .is_some()
    );
    assert_eq!(LOW_BATTERY_THRESHOLD_PCT, 20);
}

#[test]
fn unplugging_wakes_warm_dormant_and_low_battery_edge_triggers_once_per_drop() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    // Initial plugged snapshot at 25% -> silent.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        25,
        true,
        true,
        false,
        Some(90),
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    session.platform_mut().clear_commands();

    // Unplug at 25% -> wakes WarmDormant into Unplugged CompactPill.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        25, false, false, false, None,
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::Unplugged)
    );
    assert_eq!(
        BatteryAlertKind::Unplugged.status_label(session.machine().battery().snapshot()),
        "Unplugged"
    );

    // Auto-dismiss returns to WarmDormant.
    let dismiss = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("unplug dismiss timer");
    session.dispatch(dismiss);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    session.platform_mut().clear_commands();

    // Drain 25% -> 21%: still above threshold -> stays WarmDormant with zero alerts.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        21, false, false, false, None,
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().battery().active_alert(), None);
    assert!(session.platform().commands().is_empty());

    // Cross into 20% -> edge-triggers LowBattery alert ONCE.
    let low_20 = snap(20, false, false, false, None);
    session.dispatch(PlatformEvent::BatteryUpdated(Some(low_20)));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::LowBattery)
    );
    assert_eq!(low_20.accent(), BatteryAccent::LowBattery);
    assert_eq!(
        BatteryAlertKind::LowBattery.status_label(Some(low_20)),
        "Low Battery"
    );

    let dismiss_low = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("low battery dismiss timer");
    session.dispatch(dismiss_low);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    session.platform_mut().clear_commands();

    // Subsequent 1% drops (19%, 18%, 10%) MUST NOT re-trigger LowBattery spam!
    for pct in [19_u8, 18, 15, 10] {
        session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
            pct, false, false, false, None,
        ))));
        assert_eq!(
            session.machine().phase(),
            NotchPhase::WarmDormant,
            "drop to {pct}% must not re-wake Dormant"
        );
        assert_eq!(session.machine().battery().active_alert(), None);
        assert!(session.platform().commands().is_empty());
    }

    // Plug in (resets low-battery latch), charge above 20%, unplug, then cross <= 20% again -> fires cleanly!
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        10,
        true,
        true,
        false,
        Some(110),
    ))));
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::PluggedIn)
    );
    let d1 = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("plug dismiss");
    session.dispatch(d1);

    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        25,
        true,
        true,
        false,
        Some(80),
    ))));
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        25, false, false, false, None,
    ))));
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::Unplugged)
    );
    let d2 = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("unplug dismiss");
    session.dispatch(d2);

    // Crossing back to 19% after charging above 20% fires LowBattery cleanly again.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        19, false, false, false, None,
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::LowBattery)
    );
}

#[test]
fn unplugging_while_already_low_fires_unplugged_once_and_does_not_spam_low_battery_next_tick() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        15,
        true,
        true,
        false,
        Some(95),
    ))));
    // Unplug at 15% -> Unplugged alert (not double-alert).
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        15, false, false, false, None,
    ))));
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::Unplugged)
    );
    let d = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("unplug dismiss");
    session.dispatch(d);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

    // Next 1% drop to 14% must remain latched (no immediate duplicate LowBattery popup).
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        14, false, false, false, None,
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().battery().active_alert(), None);
}

#[test]
fn low_power_mode_toggle_updates_accent_and_revision_without_spurious_dormant_wake() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    // LowPowerMode arriving before initial snapshot is preserved when initial snapshot arrives.
    session.dispatch(PlatformEvent::LowPowerModeChanged { enabled: true });
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        60, false, false, false, None,
    ))));
    let seeded = session
        .machine()
        .battery()
        .snapshot()
        .expect("snapshot seeded");
    assert!(seeded.is_low_power);
    assert_eq!(seeded.accent(), BatteryAccent::LowPower);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    session.platform_mut().clear_commands();

    // Disable Low Power Mode -> updates accent to Normal, bumps revision, zero wake.
    let rev_before = session.machine().battery().revision();
    session.dispatch(PlatformEvent::LowPowerModeChanged { enabled: false });
    let after_off = session.machine().battery().snapshot().expect("snapshot");
    assert!(!after_off.is_low_power);
    assert_eq!(after_off.accent(), BatteryAccent::Normal);
    assert!(session.machine().battery().revision() > rev_before);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert!(session.platform().commands().is_empty());

    // Duplicate LowPowerModeChanged { enabled: false } is a zero-churn no-op.
    let rev_same = session.machine().battery().revision();
    session.dispatch(PlatformEvent::LowPowerModeChanged { enabled: false });
    assert_eq!(session.machine().battery().revision(), rev_same);

    // Re-enable Low Power Mode -> amber accent even if plugged/low-battery.
    session.dispatch(PlatformEvent::LowPowerModeChanged { enabled: true });
    let after_on = session.machine().battery().snapshot().expect("snapshot");
    assert!(after_on.is_low_power);
    assert_eq!(after_on.accent(), BatteryAccent::LowPower);
    assert!(session.machine().battery().revision() > rev_same);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn rapid_plug_then_unplug_replaces_alert_and_fences_stale_dismiss_attempt() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        50, false, false, false, None,
    ))));

    // Plug in -> schedules dismiss Attempt #1.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        50,
        true,
        true,
        false,
        Some(60),
    ))));
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::PluggedIn)
    );
    let (stale_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::BatteryAlertDismiss)
        .expect("first dismiss attempt");

    // Unplug immediately -> replaces alert with Unplugged and Attempt #2.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        50, false, false, false, None,
    ))));
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::Unplugged)
    );
    let (live_attempt, _) = session
        .platform()
        .pending_timer(TimerKind::BatteryAlertDismiss)
        .expect("second dismiss attempt");
    assert_ne!(stale_attempt, live_attempt);

    // Stale Attempt #1 firing late must be ignored cleanly!
    session.dispatch(PlatformEvent::TimerFired {
        kind: TimerKind::BatteryAlertDismiss,
        attempt: stale_attempt,
    });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::Unplugged)
    );

    // Live Attempt #2 dismisses cleanly back to WarmDormant.
    let fired = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("live attempt fires");
    session.dispatch(fired);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
    assert_eq!(session.machine().battery().active_alert(), None);
}

#[test]
fn battery_alert_auto_dismiss_preserves_active_music_compact_pill_and_resizes_back() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        70, false, false, false, None,
    ))));

    // Music starts -> enters CompactPill at standard music compact pill canvas size.
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::compact_pill_canvas_size())
    );
    session.platform_mut().clear_commands();

    // Plug in while Music is active -> stays CompactPill, widens to battery pill canvas size.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        70,
        true,
        true,
        false,
        Some(40),
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::PluggedIn)
    );
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::compact_battery_pill_canvas_size())
    );

    // Battery alert dismisses after 3s -> MUST remain in CompactPill for Music and resize back!
    let dismiss = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("battery dismiss timer");
    session.dispatch(dismiss);

    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.machine().battery().active_alert(), None);
    assert!(session.machine().is_media_active());
    assert!(session.platform().overlay_visible());
    assert_eq!(
        session.platform().overlay_size(),
        Some(NotchDimensions::compact_pill_canvas_size())
    );
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn battery_alert_while_expanded_keeps_notch_expanded_and_quit_or_force_deep_cancels_timer() {
    use glance_core::platform::TrayAction;

    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        80, false, false, false, None,
    ))));

    // Expand notch, then plug in -> remains ExpandedNotch without collapsing.
    session.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        80,
        true,
        true,
        false,
        Some(25),
    ))));
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        session.machine().battery().active_alert(),
        Some(BatteryAlertKind::PluggedIn)
    );

    // Dismiss timer fires while expanded -> clears active_alert while staying expanded.
    let d = session
        .platform_mut()
        .fire_timer(TimerKind::BatteryAlertDismiss)
        .expect("dismiss while expanded");
    session.dispatch(d);
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().battery().active_alert(), None);

    // Unplug while expanded, then ForceDeepDormant -> cancels timer and parks GPU cleanly.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        80, false, false, false, None,
    ))));
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::BatteryAlertDismiss)
            .is_some()
    );
    session.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(session.machine().phase(), NotchPhase::DeepDormant);
    assert_eq!(session.machine().battery().active_alert(), None);
    assert!(session.platform().pending_timers().is_empty());

    // Plug in to wake -> then TrayAction::Quit cancels dismiss timer cleanly.
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        80,
        true,
        true,
        false,
        Some(20),
    ))));
    assert!(
        session
            .platform()
            .pending_timer(TimerKind::BatteryAlertDismiss)
            .is_some()
    );
    session.dispatch(PlatformEvent::TrayAction(TrayAction::Quit));
    assert!(session.platform().quit_requested());
    assert!(session.platform().pending_timers().is_empty());
}

#[test]
fn desktop_mac_without_battery_and_snapshot_normalization_work_cleanly() {
    // Normalization clamps percentage and formats time-to-full accurately.
    let over = snap(140, false, true, false, Some(95));
    assert_eq!(over.level_pct, 100);
    assert!(over.is_plugged, "is_charging implies is_plugged");
    assert_eq!(over.time_to_full_label().as_deref(), Some("1h 35m"));

    let exact_hour = snap(50, true, true, false, Some(60));
    assert_eq!(exact_hour.time_to_full_label().as_deref(), Some("1h"));

    let mins_only = snap(82, true, true, false, Some(42));
    assert_eq!(mins_only.time_to_full_label().as_deref(), Some("42m"));

    let not_charging = snap(100, true, false, false, Some(15));
    assert_eq!(not_charging.minutes_to_full, None);
    assert_eq!(not_charging.time_to_full_label(), None);
    assert_eq!(
        BatteryAlertKind::PluggedIn.status_label(Some(not_charging)),
        "Charged"
    );

    // Desktop Mac sending None leaves Dormant quiet and clears any prior battery source.
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(None));
    assert_eq!(session.machine().battery().snapshot(), None);
    assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);
}

#[test]
fn randomized_battery_and_notch_walk_preserves_strict_timer_and_phase_invariants() {
    let mut session = NotchSession::start(
        NotchConfig::default(),
        FakePlatform::new(vec![macbook_display()]),
    );
    session.dispatch(PlatformEvent::BatteryUpdated(Some(snap(
        60, false, false, false, None,
    ))));

    let mut seed: u64 = 0xBA77_E81E_CAFE_1234;
    let mut next_u32 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 32) as u32
    };

    for step in 0..1_500 {
        let ev = match next_u32() % 12 {
            0..=3 => {
                let pct = (next_u32() % 101) as u8;
                let plugged = (next_u32() & 1) == 1;
                let charging = plugged && ((next_u32() & 1) == 1);
                let lpm = (next_u32() & 1) == 1;
                let ttf = charging.then_some(1 + (next_u32() % 120));
                PlatformEvent::BatteryUpdated(Some(snap(pct, plugged, charging, lpm, ttf)))
            }
            4 => PlatformEvent::LowPowerModeChanged {
                enabled: (next_u32() & 1) == 1,
            },
            5 => PlatformEvent::MediaActivityChanged {
                active: (next_u32() & 1) == 1,
            },
            6 => PlatformEvent::ToggleNotch,
            7 => PlatformEvent::EscapePressed,
            8 => PlatformEvent::ForceDeepDormant,
            9 => PlatformEvent::BatteryUpdated(None),
            _ => {
                let kind = match next_u32() % 3 {
                    0 => TimerKind::BatteryAlertDismiss,
                    1 => TimerKind::DeepDormant,
                    _ => TimerKind::HoverLeave,
                };
                if let Some(fired) = session.platform_mut().fire_timer(kind) {
                    fired
                } else {
                    PlatformEvent::TimerFired {
                        kind,
                        attempt: rune_core::machine::Attempt(next_u32() % 6),
                    }
                }
            }
        };

        session.dispatch(ev.clone());

        let m = session.machine();
        let p = session.platform();
        assert_eq!(
            p.overlay_visible(),
            m.is_visible(),
            "step {step} ({ev:?}): overlay_visible mismatch"
        );
        assert_eq!(
            p.gpu_parked(),
            m.is_deep_dormant(),
            "step {step} ({ev:?}): gpu_parked mismatch"
        );
        assert_eq!(
            p.pending_timer(TimerKind::BatteryAlertDismiss).is_some(),
            m.battery().has_pending_timer(),
            "step {step} ({ev:?}): battery dismiss timer tracking mismatch"
        );
        if m.is_deep_dormant() {
            assert!(
                p.pending_timer(TimerKind::BatteryAlertDismiss).is_none(),
                "step {step}: DeepDormant must never retain a battery dismiss timer"
            );
        }
    }
}
