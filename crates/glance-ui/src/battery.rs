//! Memoized Battery live-activity views (compact transient alert pill + expanded header pill).
//!
//! Built strictly from Rune uber-quad rounded rects and compile-time static vector `Icon`s:
//! zero offscreen `Rgba16Float` layers, zero `.clip_rounded()` / `.blur()`, and wrapped in
//! `rune::memo` keyed on `battery.revision()` so unchanged commits incur zero allocations.

use glance_core::battery::{BatteryAccent, BatteryAlertKind, BatterySnapshot, BatteryState};
use rune::color::srgb_decode;
use rune::{Color, El, TextStyle, el, icon, memo, row, spacer, text};

use crate::icons;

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

fn srgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: srgb_decode(f32::from(r) / 255.0),
        g: srgb_decode(f32::from(g) / 255.0),
        b: srgb_decode(f32::from(b) / 255.0),
        a: 1.0,
    }
}

fn accent_color(accent: BatteryAccent) -> Color {
    match accent {
        BatteryAccent::Normal => Color::WHITE.alpha(0.92),
        BatteryAccent::Charging => srgb(48, 209, 88),
        BatteryAccent::LowPower => srgb(255, 204, 10),
        BatteryAccent::LowBattery => srgb(255, 69, 58),
    }
}

fn label_color(accent: BatteryAccent) -> Color {
    match accent {
        BatteryAccent::Normal => Color::WHITE.alpha(0.88),
        BatteryAccent::Charging => srgb(48, 209, 88),
        BatteryAccent::LowPower => srgb(255, 204, 10),
        BatteryAccent::LowBattery => srgb(255, 69, 58),
    }
}

/// Pure uber-quad proportional battery capsule (body border + proportional inset fill + right nub).
///
/// Never uses `.clip_rounded()` or `.clip_corners()`: the fill width is clamped strictly
/// inside `body_w - 2 * inset` so Metal renders every piece in the single instanced uber pass.
fn battery_gauge(
    snapshot: BatterySnapshot,
    body_w: f32,
    body_h: f32,
    fill_key: &'static str,
) -> El {
    let accent = snapshot.accent();
    let fill_col = accent_color(accent);
    let border_col = match accent {
        BatteryAccent::Normal => Color::WHITE.alpha(0.46),
        BatteryAccent::Charging | BatteryAccent::LowPower | BatteryAccent::LowBattery => {
            fill_col.alpha(0.60)
        }
    };
    let nub_col = match accent {
        BatteryAccent::Normal => Color::WHITE.alpha(0.42),
        BatteryAccent::Charging | BatteryAccent::LowPower | BatteryAccent::LowBattery => {
            fill_col.alpha(0.55)
        }
    };

    let border_w = 1.2;
    let pad = 2.0;
    let inner_w = (body_w - 2.0 * pad).max(0.0);
    let inner_h = (body_h - 2.0 * pad).max(1.0);
    let fill_w = if snapshot.level_pct == 0 {
        0.0
    } else {
        (inner_w * snapshot.fill_fraction()).clamp(2.0_f32.min(inner_w), inner_w)
    };

    let fill_bar = el()
        .key(fill_key)
        .w(fill_w)
        .h(inner_h)
        .radius(1.4)
        .fill(fill_col);

    let capsule = row()
        .size(body_w, body_h)
        .px(pad)
        .py(pad)
        .radius(3.2)
        .border(border_w, border_col)
        .items_center()
        .justify_start()
        .child(fill_bar);

    let nub = el()
        .size(1.8, (body_h * 0.42).max(4.0))
        .corners([0.0, 1.1, 1.1, 0.0])
        .fill(nub_col);

    row().items_center().gap(1.0).child(capsule).child(nub)
}

/// Renders the Tier 1 transient compact battery alert pill flanking the closed notch.
///
/// Left wing displays the concise status label (`"Charging"`, `"Plugged In"`, `"Unplugged"`,
/// `"Low Battery"`); right wing displays percentage, proportional battery gauge, and crisp
/// charging bolt / AC plug glyph — leaving the center hardware notch area 100% unobstructed.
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
            BatteryAccent::Normal => Color::WHITE.alpha(0.92),
            _ => status_col,
        };

        let left_wing = row().key(KEY_COMPACT_BATTERY_LEFT).items_center().child(
            text(alert.status_label(snapshot))
                .font(TextStyle::new(11.0, 600.0))
                .color(status_col)
                .single_line(),
        );

        let mut right_wing = row()
            .key(KEY_COMPACT_BATTERY_RIGHT)
            .items_center()
            .gap(4.5)
            .child(
                text(format!("{}%", effective.level_pct))
                    .font(TextStyle::new(11.0, 600.0))
                    .color(pct_col)
                    .single_line(),
            )
            .child(battery_gauge(
                effective,
                22.0,
                11.0,
                KEY_COMPACT_BATTERY_FILL,
            ));

        if effective.is_charging {
            right_wing = right_wing.child(
                icon(&icons::BOLT_ICON, 10.5)
                    .key(KEY_COMPACT_BATTERY_BOLT)
                    .color(status_col),
            );
        } else if effective.is_plugged {
            right_wing = right_wing.child(
                icon(&icons::PLUG_ICON, 10.0)
                    .key(KEY_COMPACT_BATTERY_PLUG)
                    .color(status_col),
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

/// Renders the live memoized battery indicator pill inside the expanded notch header bar.
///
/// Returns `None` on desktop Macs without an internal battery so the header cleanly falls
/// back to its minimal brand mark without showing a phantom `0%` battery.
pub fn header_pill_view(battery: &BatteryState) -> Option<El> {
    let snapshot = battery.snapshot()?;
    let rev = battery.revision();

    Some(memo(KEY_BATTERY_HEADER_PILL, rev, move || {
        let accent = snapshot.accent();
        let tint = label_color(accent);
        let (pill_bg, pill_border) = match accent {
            BatteryAccent::Normal => (Color::WHITE.alpha(0.065), Color::WHITE.alpha(0.095)),
            BatteryAccent::Charging | BatteryAccent::LowPower | BatteryAccent::LowBattery => {
                (tint.alpha(0.11), tint.alpha(0.24))
            }
        };

        let mut pill = row()
            .px(7.5)
            .py(3.0)
            .radius(7.0)
            .fill(pill_bg)
            .border(1.0, pill_border)
            .items_center()
            .gap(4.5);

        if snapshot.is_charging {
            pill = pill.child(
                icon(&icons::BOLT_ICON, 10.0)
                    .key(KEY_BATTERY_HEADER_BOLT)
                    .color(tint),
            );
        } else if snapshot.is_plugged {
            pill = pill.child(
                icon(&icons::PLUG_ICON, 9.5)
                    .key(KEY_BATTERY_HEADER_PLUG)
                    .color(tint),
            );
        }

        pill = pill
            .child(battery_gauge(snapshot, 20.0, 10.0, KEY_BATTERY_HEADER_FILL))
            .child(
                text(format!("{}%", snapshot.level_pct))
                    .font(TextStyle::new(10.5, 600.0))
                    .color(match accent {
                        BatteryAccent::Normal => Color::WHITE.alpha(0.86),
                        _ => tint,
                    })
                    .single_line(),
            );

        if let Some(ttf) = snapshot.time_to_full_label() {
            pill = pill.child(
                text(format!("\u{00B7} {ttf}"))
                    .font(TextStyle::new(10.0, 500.0))
                    .color(Color::WHITE.alpha(0.46))
                    .single_line(),
            );
        }

        pill
    }))
}
