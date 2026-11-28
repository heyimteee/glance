//! Seam-2 domain tests for battery labels, normalization, accents and scene state.

use std::time::Duration;

use glance_core::battery::{
    BatteryAccent, BatteryAlertKind, BatterySnapshot, BatteryState, DEFAULT_BATTERY_ALERT_DURATION,
    LOW_BATTERY_THRESHOLD_PCT,
};

#[test]
fn alert_labels_cover_charging_charged_plugged_unplugged_and_low() {
    let charging = BatterySnapshot::new(40, true, true, false, Some(75));
    let charged = BatterySnapshot::new(100, true, false, false, None);
    let plugged = BatterySnapshot::new(40, true, false, false, None);
    assert_eq!(
        BatteryAlertKind::PluggedIn.status_label(Some(charging)),
        "Charging"
    );
    assert_eq!(
        BatteryAlertKind::PluggedIn.status_label(Some(charged)),
        "Charged"
    );
    assert_eq!(
        BatteryAlertKind::PluggedIn.status_label(Some(plugged)),
        "Plugged In"
    );
    assert_eq!(BatteryAlertKind::PluggedIn.status_label(None), "Plugged In");
    assert_eq!(BatteryAlertKind::Unplugged.status_label(None), "Unplugged");
    assert_eq!(
        BatteryAlertKind::LowBattery.status_label(None),
        "Low Battery"
    );
}

#[test]
fn snapshots_normalize_clamp_and_resolve_macos_accents() {
    let normalized = BatterySnapshot::new(120, false, false, false, Some(30));
    assert_eq!(normalized.level_pct, 100);
    assert!(!normalized.is_plugged);
    assert_eq!(normalized.minutes_to_full, None, "not charging");
    assert_eq!(normalized.fill_fraction(), 1.0);
    assert_eq!(normalized.accent(), BatteryAccent::Normal);

    let low = BatterySnapshot::new(20, false, false, false, None);
    assert!(low.is_low_battery());
    assert_eq!(low.fill_fraction(), 0.2);
    assert_eq!(low.accent(), BatteryAccent::LowBattery);
    assert_eq!(
        BatterySnapshot::new(21, false, false, false, None).accent(),
        BatteryAccent::Normal
    );
    assert_eq!(LOW_BATTERY_THRESHOLD_PCT, 20);

    let charging = BatterySnapshot::new(30, false, true, false, Some(75));
    assert!(charging.is_plugged, "charging implies plugged");
    assert_eq!(charging.accent(), BatteryAccent::Charging);
    assert_eq!(charging.time_to_full_label().as_deref(), Some("1h 15m"));
    assert_eq!(
        BatterySnapshot::new(30, true, true, false, Some(120))
            .time_to_full_label()
            .as_deref(),
        Some("2h")
    );
    assert_eq!(
        BatterySnapshot::new(30, true, true, false, Some(42))
            .time_to_full_label()
            .as_deref(),
        Some("42m")
    );
    assert_eq!(
        BatterySnapshot::new(30, true, false, false, Some(42)).time_to_full_label(),
        None
    );
    assert_eq!(
        BatterySnapshot::new(30, true, true, false, Some(0)).time_to_full_label(),
        None
    );

    let low_power = BatterySnapshot::new(50, true, true, true, None);
    assert_eq!(low_power.accent(), BatteryAccent::LowPower);
    assert_eq!(low_power.normalized(), low_power);
}

#[test]
fn battery_state_scene_exposes_its_alert_and_timer_contract() {
    let mut state = BatteryState::default();
    assert_eq!(state.alert_duration(), DEFAULT_BATTERY_ALERT_DURATION);
    assert!(!state.has_active_alert());
    assert!(!state.has_pending_timer());
    assert_eq!(state.revision(), 0);

    state.set_for_scene(
        Some(BatterySnapshot::new(15, false, false, false, None)),
        Some(BatteryAlertKind::LowBattery),
    );
    assert!(state.has_active_alert());
    assert_eq!(state.active_alert(), Some(BatteryAlertKind::LowBattery));
    assert_eq!(
        state.snapshot().map(|snapshot| snapshot.level_pct),
        Some(15)
    );
    assert!(!state.has_pending_timer(), "scene setup never arms a timer");
    assert_eq!(state.revision(), 1);

    let mut custom = BatteryState::new(Duration::from_secs(9));
    assert_eq!(custom.alert_duration(), Duration::from_secs(9));
    custom.set_for_scene(None, None);
    assert!(!custom.has_active_alert());
    assert!(custom.snapshot().is_none());
}
