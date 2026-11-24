use glance_core::battery::BatterySnapshot;
use glance_macos::battery::{RawPowerSource, parse_power_sources};

#[test]
fn filters_internal_battery_ignoring_ups_and_accessories() {
    let sources = [
        RawPowerSource {
            source_type: Some("UPS"),
            is_present: Some(true),
            current_capacity: Some(100),
            max_capacity: Some(100),
            power_source_state: Some("AC Power"),
            is_charging: false,
            time_to_full_mins: Some(-1),
        },
        RawPowerSource {
            source_type: Some("InternalBattery"),
            is_present: Some(true),
            current_capacity: Some(82),
            max_capacity: Some(100),
            power_source_state: Some("AC Power"),
            is_charging: true,
            time_to_full_mins: Some(42),
        },
    ];

    let snap = parse_power_sources(sources, false).expect("internal battery parsed");
    assert_eq!(snap, BatterySnapshot::new(82, true, true, false, Some(42)));
}

#[test]
fn handles_raw_mah_capacity_calculating_time_sentinels_and_low_power_mode() {
    // Raw mAh readings (e.g. 1250 / 5000 = 25%) and calculating sentinel (-1).
    let sources = [RawPowerSource {
        source_type: Some("InternalBattery"),
        is_present: None, // Optional key absent -> assumed present
        current_capacity: Some(1250),
        max_capacity: Some(5000),
        power_source_state: Some("Battery Power"),
        is_charging: false,
        time_to_full_mins: Some(-1),
    }];

    let snap = parse_power_sources(sources, true).expect("parsed");
    assert_eq!(snap, BatterySnapshot::new(25, false, false, true, None));
}

#[test]
fn desktop_mac_missing_or_absent_internal_battery_returns_none() {
    // Empty list (Mac Studio / Mac mini) -> None
    assert_eq!(parse_power_sources([], false), None);

    // Only non-present or zero max capacity -> None
    let invalid = [
        RawPowerSource {
            source_type: Some("InternalBattery"),
            is_present: Some(false),
            current_capacity: Some(50),
            max_capacity: Some(100),
            power_source_state: Some("Battery Power"),
            is_charging: false,
            time_to_full_mins: None,
        },
        RawPowerSource {
            source_type: Some("InternalBattery"),
            is_present: Some(true),
            current_capacity: Some(50),
            max_capacity: Some(0),
            power_source_state: Some("Battery Power"),
            is_charging: false,
            time_to_full_mins: None,
        },
    ];
    assert_eq!(parse_power_sources(invalid, false), None);
}
