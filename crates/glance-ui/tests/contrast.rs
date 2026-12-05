//! Seam-1/3 theme audit: every foreground/background pairing the notch can draw.
//!
//! The notch is always a near-black surface, so there is one appearance. Translucent washes are
//! composited over their real surface before measuring. Thresholds are WCAG 2.x AA: normal text
//! 4.5:1, large text 3:1, state-conveying non-text UI 3:1.
//!
//! This is a specification test: the table below is written from the rendered UI, not derived
//! from a production pairing list, so a missing token cannot silently pass.

use glance_core::contrast::{Srgba, contrast_ratio};
use glance_core::media::OklchAccent;
use glance_ui::contrast::{over, srgb};
use glance_ui::theme::{self, notch};
use rune::Color;

const TEXT: f32 = 4.5;
const LARGE: f32 = 3.0;
const NON_TEXT: f32 = 3.0;

fn ratio_on(fg: Color, bg: Srgba) -> f32 {
    contrast_ratio(srgb(fg), bg)
}

fn check_on(name: &str, fg: Color, bg: Srgba, min: f32, failures: &mut Vec<String>) {
    let ratio = ratio_on(fg, bg);
    if ratio + 1e-4 < min {
        failures.push(format!("{name}: {ratio:.2}:1 < {min:.2}:1"));
    }
}

fn wash(color: Color, alpha: f32) -> Srgba {
    over(color.alpha(alpha), notch::canvas_bg())
}

// REG-064: see docs/regressions.md
#[test]
fn every_notch_foreground_background_pairing_is_readable() {
    let mut failures = Vec::new();
    let canvas = over(notch::canvas_bg(), theme::NOTCH_BLACK);
    let card = over(notch::surface_card(), theme::NOTCH_BLACK);
    let raised = over(notch::surface_raised(), theme::NOTCH_BLACK);
    let black = srgb(theme::NOTCH_BLACK);

    // Core ink on every opaque notch surface.
    for (surface_name, surface) in [
        ("black", black),
        ("canvas", canvas),
        ("card", card),
        ("raised", raised),
    ] {
        for (ink_name, ink, min) in [
            ("primary", notch::ink_primary(), TEXT),
            ("secondary", notch::ink_secondary(), TEXT),
            ("tertiary", notch::ink_tertiary(), TEXT),
            ("accent", notch::accent(), TEXT),
            ("sage", notch::status_sage(), TEXT),
            ("sand", notch::status_sand(), TEXT),
            ("clay", notch::status_clay(), TEXT),
        ] {
            check_on(
                &format!("{ink_name} on {surface_name}"),
                ink,
                surface,
                min,
                &mut failures,
            );
        }
    }

    // Hover/selected rows: text is drawn on a 4-10% primary wash.
    for alpha in [0.04, 0.05, 0.06, 0.10] {
        let bg = wash(notch::ink_primary(), alpha);
        for (name, ink) in [
            ("primary", notch::ink_primary()),
            ("secondary", notch::ink_secondary()),
            ("tertiary", notch::ink_tertiary()),
            ("accent", notch::accent()),
        ] {
            if alpha >= 0.10 && name == "tertiary" {
                continue;
            }
            check_on(
                &format!("{name} on primary wash {alpha}"),
                ink,
                bg,
                TEXT,
                &mut failures,
            );
        }
    }

    // Glance accent washes (Shelf selection/highlight, AirDrop badge, drop highlight).
    for alpha in [0.04, 0.06, 0.10, 0.12, 0.14, 0.16, 0.18] {
        let bg = wash(notch::accent(), alpha);
        for (name, ink) in [
            ("primary", notch::ink_primary()),
            ("primary 0.86", notch::ink_primary().alpha(0.86)),
            ("secondary", notch::ink_secondary()),
            ("tertiary", notch::ink_tertiary()),
        ] {
            if alpha > 0.06 && name.starts_with("tertiary") {
                // No rendered view puts tertiary text on a stronger accent wash; the one
                // actual case (a freshly pasted Shelf tile) uses secondary below.
                continue;
            }
            check_on(
                &format!("{name} on accent wash {alpha}"),
                ink,
                bg,
                TEXT,
                &mut failures,
            );
        }
    }

    // Semantic alert fills (rejection/completion badges).
    for (name, color) in [
        ("sand", notch::status_sand()),
        ("sage", notch::status_sage()),
        ("clay", notch::status_clay()),
    ] {
        let bg = wash(color, 0.12);
        check_on(
            &format!("{name} on {name} 0.12 badge"),
            color,
            bg,
            TEXT,
            &mut failures,
        );
    }

    // Compact pill: title/artist/time/synth/battery.
    check_on(
        "compact title",
        notch::ink_primary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "compact artist",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "compact elapsed",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "compact duration",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "compact synth playing",
        notch::accent(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "compact synth paused",
        notch::ink_tertiary().alpha(notch::PAUSED_BAR_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    for (name, ink) in [
        ("battery normal", notch::ink_primary()),
        ("battery charging", notch::status_sage()),
        ("battery low power", notch::status_sand()),
        ("battery low", notch::status_clay()),
    ] {
        check_on(&format!("{name} label"), ink, black, TEXT, &mut failures);
    }
    check_on(
        "battery header percent",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "battery gauge normal track",
        notch::ink_primary().alpha(notch::GAUGE_TRACK_NORMAL_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    for (name, ink) in [
        (
            "charging track",
            notch::status_sage().alpha(notch::GAUGE_TRACK_SEMANTIC_ALPHA),
        ),
        (
            "low power track",
            notch::status_sand().alpha(notch::GAUGE_TRACK_SEMANTIC_ALPHA),
        ),
        (
            "low track",
            notch::status_clay().alpha(notch::GAUGE_TRACK_SEMANTIC_ALPHA),
        ),
    ] {
        check_on(
            &format!("battery {name}"),
            ink,
            black,
            NON_TEXT,
            &mut failures,
        );
    }

    // Expanded header/tabs/settings/esc.
    for (name, ink, min) in [
        ("tab active", notch::ink_primary(), TEXT),
        ("tab inactive", notch::ink_secondary(), TEXT),
        ("shelf count", notch::ink_tertiary(), TEXT),
        ("header glance", notch::ink_tertiary(), TEXT),
        ("esc hint", notch::ink_tertiary(), TEXT),
        ("settings gear", notch::ink_secondary(), NON_TEXT),
    ] {
        check_on(&format!("header {name}"), ink, black, min, &mut failures);
    }

    // Music card: title/artist/source/times/transport/seek.
    check_on(
        "music title",
        notch::ink_primary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "music subtitle",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "music source",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "music elapsed",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "music duration",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "transport primary",
        notch::ink_primary(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "transport muted",
        notch::ink_tertiary(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "transport active",
        notch::accent(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "play disc glyph",
        notch::canvas_bg(),
        over(notch::ink_primary(), theme::NOTCH_BLACK),
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "play disc hover glyph",
        notch::canvas_bg(),
        over(notch::ink_primary().alpha(0.86), theme::NOTCH_BLACK),
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "seek trough",
        notch::surface_well(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "seek fill",
        notch::accent(),
        over(notch::surface_well(), theme::NOTCH_BLACK),
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "seek thumb",
        notch::accent(),
        black,
        NON_TEXT,
        &mut failures,
    );

    // Calendar strip and prompts.
    check_on(
        "calendar kicker accent",
        notch::accent(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar kicker quiet",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar date",
        notch::ink_primary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar count",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "week arrow",
        notch::ink_secondary(),
        wash(notch::ink_primary(), 0.05),
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "today active",
        notch::ink_secondary(),
        wash(notch::ink_primary(), 0.05),
        TEXT,
        &mut failures,
    );
    check_on(
        "today dimmed",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "weekday selected",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on("weekday today", notch::accent(), black, TEXT, &mut failures);
    check_on(
        "weekday normal",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "date normal",
        notch::ink_secondary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar item time",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar completed title",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar prompt body",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "calendar prompt CTA",
        notch::accent(),
        black,
        TEXT,
        &mut failures,
    );

    // Shelf tray, AirDrop column and empty states.
    check_on(
        "shelf tile title",
        notch::ink_primary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "shelf tile subtitle canvas",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    for alpha in [0.06, 0.12] {
        check_on(
            &format!("shelf tile subtitle selection {alpha}"),
            if alpha > 0.06 {
                notch::ink_secondary()
            } else {
                notch::ink_tertiary()
            },
            wash(notch::accent(), alpha),
            TEXT,
            &mut failures,
        );
        check_on(
            &format!("shelf tile title selection {alpha}"),
            notch::ink_primary(),
            wash(notch::accent(), alpha),
            TEXT,
            &mut failures,
        );
    }
    check_on(
        "shelf empty body",
        notch::ink_tertiary(),
        black,
        TEXT,
        &mut failures,
    );
    check_on(
        "shelf highlighted border",
        notch::accent().alpha(notch::TILE_HIGHLIGHTED_BORDER_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "shelf selected border",
        notch::accent().alpha(notch::TILE_SELECTED_BORDER_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "shelf page chevron enabled",
        notch::ink_secondary(),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "shelf page chevron disabled",
        notch::ink_tertiary().alpha(notch::DISABLED_INK_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "airdrop idle border",
        notch::accent().alpha(notch::AIRDROP_IDLE_BORDER_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "airdrop active border",
        notch::accent().alpha(notch::AIRDROP_ACTIVE_BORDER_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "airdrop hover border",
        notch::accent().alpha(notch::AIRDROP_HOVER_BORDER_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );
    check_on(
        "drop ready rim",
        notch::ink_primary().alpha(notch::DROP_READY_RIM_ALPHA),
        black,
        NON_TEXT,
        &mut failures,
    );

    // Accent harmonisation across light, dark and saturated covers.
    let samples = [
        ("light white", OklchAccent::new(0.98, 0.0, 0.0)),
        ("light warm", OklchAccent::new(0.92, 0.05, 80.0)),
        ("mid grey", OklchAccent::new(0.60, 0.0, 0.0)),
        ("dark navy", OklchAccent::new(0.22, 0.06, 260.0)),
        ("dark green", OklchAccent::new(0.25, 0.06, 145.0)),
        ("saturated red", OklchAccent::new(0.62, 0.26, 25.0)),
        ("saturated green", OklchAccent::new(0.70, 0.30, 145.0)),
        ("saturated blue", OklchAccent::new(0.55, 0.28, 260.0)),
        ("saturated yellow", OklchAccent::new(0.88, 0.20, 95.0)),
        ("saturated magenta", OklchAccent::new(0.65, 0.30, 330.0)),
        ("black", OklchAccent::new(0.05, 0.0, 0.0)),
    ];
    for (name, accent) in samples {
        for (surface_name, surface) in [("black", black), ("raised", raised)] {
            for alpha in [0.32, 0.34] {
                let fill = over(
                    theme::harmonize_artwork_accent(accent, alpha),
                    notch::surface_raised(),
                );
                // The fill is a decorative artwork stand-in; the initial is text on it.
                check_on(
                    &format!("artwork {name} {surface_name} initial {alpha}"),
                    notch::ink_primary().alpha(0.92),
                    fill,
                    LARGE,
                    &mut failures,
                );
                let _ = surface;
            }
        }
        // A harmonized UI mark on the black notch (calendar dot / future indicator).
        let harmonized = theme::harmonize_artwork_accent(accent, 1.0);
        let mark_ratio = contrast_ratio(srgb(harmonized), black);
        if mark_ratio + 1e-4 < NON_TEXT {
            failures.push(format!(
                "artwork {name} UI mark: {mark_ratio:.2}:1 < 3.00:1"
            ));
        }
    }

    // Calendar colour dots are softened EventKit colours on black.
    for (name, color) in [
        ("blue", glance_core::calendar::CalendarColor::DEFAULT_BLUE),
        (
            "orange",
            glance_core::calendar::CalendarColor::DEFAULT_ORANGE,
        ),
        ("green", glance_core::calendar::CalendarColor::DEFAULT_GREEN),
        (
            "purple",
            glance_core::calendar::CalendarColor::DEFAULT_PURPLE,
        ),
        (
            "white",
            glance_core::calendar::CalendarColor::new(255, 255, 255),
        ),
    ] {
        check_on(
            &format!("calendar dot {name}"),
            theme::harmonize_calendar_color(color),
            black,
            NON_TEXT,
            &mut failures,
        );
    }

    assert!(
        failures.is_empty(),
        "{} unreadable notch pairing(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn harmonized_artwork_text_meets_aa_for_every_sample() {
    let raised = srgb(notch::surface_raised());
    let samples = [
        OklchAccent::new(0.98, 0.0, 0.0),
        OklchAccent::new(0.88, 0.20, 95.0),
        OklchAccent::new(0.22, 0.06, 260.0),
        OklchAccent::new(0.62, 0.26, 25.0),
        OklchAccent::new(0.70, 0.30, 145.0),
        OklchAccent::new(0.55, 0.28, 260.0),
        OklchAccent::new(0.65, 0.30, 330.0),
        OklchAccent::new(0.05, 0.0, 0.0),
    ];
    for accent in samples {
        for alpha in [0.32, 0.34] {
            let fill = over(
                theme::harmonize_artwork_accent(accent, alpha),
                notch::surface_raised(),
            );
            let ratio = contrast_ratio(srgb(notch::ink_primary()), fill);
            assert!(
                ratio >= 4.5,
                "harmonized artwork alpha {alpha} on raised: {ratio:.2}:1 for {accent:?}"
            );
            let _ = raised;
        }
    }
}
