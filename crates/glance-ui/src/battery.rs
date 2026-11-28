//! Memoized Battery live-activity views (compact transient alert pill + expanded header readout).
//!
//! Plain status text over a thin neutral track: no filled capsule, border, nub, blur or
//! offscreen layer. Views are wrapped in `rune::memo` keyed on `battery.revision()` so unchanged
//! commits incur zero allocations.

use glance_core::battery::{BatteryAccent, BatteryAlertKind, BatterySnapshot, BatteryState};
use rune::{Color, El, el, memo, row, spacer, text};

use crate::{icons, theme};

pub const KEY_COMPACT_BATTERY: &str = "notch-compact-battery";
pub const KEY_COMPACT_BATTERY_LEFT: &str = "compact-battery-left-wing";
pub const KEY_COMPACT_BATTERY_RIGHT: &str = "compact-battery-right-wing";
pub const KEY_COMPACT_BATTERY_FILL: &str = "compact-battery-fill";
pub const KEY_COMPACT_BATTERY_BOLT: &str = "compact-battery-bolt";
pub const KEY_COMPACT_BATTERY_PLUG: &str = "compact-battery-plug";

pub const KEY_BATTERY_HEADER_PILL: &str = "notch-battery-pill";
pub const KEY_BATTERY_HEADER_FILL: &str = "battery-header-fill";
pub const KEY_BATTERY_HEADER_BOLT: &str = "battery-header-bolt";
pub const KEY_BATTERY_HEADER_PLUG: &str = "battery-header-plug";

fn accent_color(accent: BatteryAccent) -> Color {
    match accent {
        BatteryAccent::Normal => theme::notch::ink_primary().alpha(0.90),
        BatteryAccent::Charging => theme::notch::status_sage(),
        BatteryAccent::LowPower => theme::notch::status_sand(),
        BatteryAccent::LowBattery => theme::notch::status_clay(),
    }
}

fn label_color(accent: BatteryAccent) -> Color {
    match accent {
        BatteryAccent::Normal => theme::notch::ink_primary(),
        BatteryAccent::Charging => theme::notch::status_sage(),
        BatteryAccent::LowPower => theme::notch::status_sand(),
        BatteryAccent::LowBattery => theme::notch::status_clay(),
    }
}

/// A plain proportional gauge: one quiet 3 px track with a semantic fill and no capsule border.
fn battery_gauge(
    snapshot: BatterySnapshot,
    body_w: f32,
    body_h: f32,
    fill_key: &'static str,
) -> El {
    let accent = snapshot.accent();
    let fill_col = accent_color(accent);
    let track_col = match accent {
        BatteryAccent::Normal => {
            theme::notch::ink_primary().alpha(theme::notch::GAUGE_TRACK_NORMAL_ALPHA)
        }
        BatteryAccent::Charging | BatteryAccent::LowPower | BatteryAccent::LowBattery => {
            fill_col.alpha(theme::notch::GAUGE_TRACK_SEMANTIC_ALPHA)
        }
    };

    let inner_w = body_w.max(1.0);
    let fill_w = if snapshot.level_pct == 0 {
        0.0
    } else {
        (inner_w * snapshot.fill_fraction()).clamp(2.0_f32.min(inner_w), inner_w)
    };

    row()
        .size(body_w, body_h)
        .radius(body_h * 0.5)
        .fill(track_col)
        .items_center()
        .child(
            el().key(fill_key)
                .w(fill_w)
                .h(body_h)
                .radius(body_h * 0.5)
                .fill(fill_col),
        )
}

/// Renders the Tier 1 transient compact battery alert pill flanking the closed notch.
///
/// Left wing displays the concise status label (`"Charging"`, `"Plugged In"`, `"Unplugged"`,
/// `"Low Battery"`); right wing displays the percentage, thin gauge and crisp charging bolt /
/// AC plug glyph, leaving the center hardware notch area 100% unobstructed.
pub fn compact_alert_view(battery: &BatteryState) -> El {
    let snapshot = battery.snapshot();
    let alert = battery
        .active_alert()
        .unwrap_or(BatteryAlertKind::PluggedIn);
    let rev = battery.revision();

    memo(KEY_COMPACT_BATTERY, rev, move || {
        let effective = snapshot.unwrap_or(BatterySnapshot::new(
            100,
            matches!(alert, BatteryAlertKind::PluggedIn),
            matches!(alert, BatteryAlertKind::PluggedIn),
            false,
            None,
        ));
        let accent = match alert {
            BatteryAlertKind::LowBattery if !effective.is_low_power => BatteryAccent::LowBattery,
            _ => effective.accent(),
        };
        let status_col = label_color(accent);
        let pct_col = match accent {
            BatteryAccent::Normal => theme::notch::ink_primary(),
            _ => status_col,
        };

        let left_wing = row().key(KEY_COMPACT_BATTERY_LEFT).items_center().child(
            text(alert.status_label(snapshot))
                .font(theme::body(10.5, 600.0))
                .color(status_col)
                .single_line(),
        );

        let mut right_wing = row()
            .key(KEY_COMPACT_BATTERY_RIGHT)
            .items_center()
            .gap(5.0)
            .child(
                text(format!("{}%", effective.level_pct))
                    .font(theme::number(11.0, 600.0))
                    .color(pct_col)
                    .single_line(),
            )
            .child(battery_gauge(
                effective,
                36.0,
                3.0,
                KEY_COMPACT_BATTERY_FILL,
            ));

        if effective.is_charging {
            right_wing = right_wing.child(
                icons::icon(&icons::BOLT_ICON, 10.5, status_col).key(KEY_COMPACT_BATTERY_BOLT),
            );
        } else if effective.is_plugged {
            right_wing = right_wing.child(
                icons::icon(&icons::PLUG_ICON, 10.0, status_col).key(KEY_COMPACT_BATTERY_PLUG),
            );
        }

        row()
            .w_full()
            .h_full()
            .px(12.0)
            .items_center()
            .child(left_wing)
            .child(spacer())
            .child(right_wing)
    })
}

/// Renders the live memoized battery readout inside the expanded notch header bar.
///
/// Returns `None` on desktop Macs without an internal battery so the header cleanly falls
/// back to its minimal wordmark without showing a phantom `0%` battery.
pub fn header_pill_view(battery: &BatteryState) -> Option<El> {
    let snapshot = battery.snapshot()?;
    let rev = battery.revision();

    Some(memo(KEY_BATTERY_HEADER_PILL, rev, move || {
        let accent = snapshot.accent();
        let tint = label_color(accent);

        let mut readout = row()
            .items_center()
            .gap(5.0)
            .child(
                text(format!("{}%", snapshot.level_pct))
                    .font(theme::number(10.5, 600.0))
                    .color(match accent {
                        BatteryAccent::Normal => theme::notch::ink_secondary(),
                        _ => tint,
                    })
                    .single_line(),
            )
            .child(battery_gauge(snapshot, 34.0, 3.0, KEY_BATTERY_HEADER_FILL));

        if snapshot.is_charging {
            readout = readout
                .child(icons::icon(&icons::BOLT_ICON, 10.0, tint).key(KEY_BATTERY_HEADER_BOLT));
        } else if snapshot.is_plugged {
            readout = readout
                .child(icons::icon(&icons::PLUG_ICON, 9.5, tint).key(KEY_BATTERY_HEADER_PLUG));
        }

        if let Some(ttf) = snapshot.time_to_full_label() {
            readout = readout.child(
                text(format!("\u{00B7} {ttf}"))
                    .font(theme::number(9.5, 500.0))
                    .color(theme::notch::ink_tertiary())
                    .single_line(),
            );
        }

        readout
    }))
}
