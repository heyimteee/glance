use glance_core::calendar::CalendarColor;
use glance_core::media::OklchAccent;
use glance_ui::theme;
use rune::Color;

fn assert_valid_color(c: Color, name: &str) {
    for (ch, v) in [("r", c.r), ("g", c.g), ("b", c.b), ("a", c.a)] {
        assert!(
            v.is_finite() && (0.0..=1.0).contains(&v),
            "{name}.{ch} out of range: {v}"
        );
    }
}

fn srgb_encode(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_channel_spread(c: Color) -> f32 {
    let r = srgb_encode(c.r);
    let g = srgb_encode(c.g);
    let b = srgb_encode(c.b);
    r.max(g).max(b) - r.min(g).min(b)
}

#[test]
fn palette_tokens_are_valid_warm_obsidian_and_never_neon() {
    let tokens = [
        ("notch_black", theme::NOTCH_BLACK),
        ("canvas_bg", theme::canvas_bg()),
        ("sidebar_bg", theme::sidebar_bg()),
        ("surface_card", theme::surface_card()),
        ("surface_raised", theme::surface_raised()),
        ("surface_well", theme::surface_well()),
        ("ink_primary", theme::ink_primary()),
        ("ink_secondary", theme::ink_secondary()),
        ("ink_tertiary", theme::ink_tertiary()),
        ("ink_inverse", theme::ink_inverse()),
        ("accent_platinum", theme::accent_platinum()),
        ("accent_slate", theme::accent_slate()),
        ("status_sage", theme::status_sage()),
        ("status_sand", theme::status_sand()),
        ("status_clay", theme::status_clay()),
        ("hairline_subtle", theme::hairline_subtle()),
    ];

    for (name, color) in tokens {
        assert_valid_color(color, name);
        // No token may be a hyper-saturated neon (e.g. #0A84FF has sRGB spread = 0.96).
        assert!(
            srgb_channel_spread(color) < 0.42,
            "token {name} is overly saturated (sRGB spread={:.3})",
            srgb_channel_spread(color)
        );
    }

    // Surface luminance climbs monotonically from sidebar -> canvas -> card -> raised -> primary ink.
    assert!(theme::sidebar_bg().r < theme::canvas_bg().r);
    assert!(theme::canvas_bg().r < theme::surface_card().r);
    assert!(theme::surface_card().r < theme::surface_raised().r);
    assert!(theme::surface_raised().r < theme::ink_tertiary().r);
    assert!(theme::ink_tertiary().r < theme::ink_secondary().r);
    assert!(theme::ink_secondary().r < theme::ink_primary().r);
}

#[test]
fn harmonize_artwork_accent_desaturates_neon_cover_art_to_quiet_gallery_tone() {
    let neon_magenta = OklchAccent::new(0.92, 0.34, 325.0);
    let neon_cyan = OklchAccent::new(0.88, 0.28, 195.0);
    let near_black = OklchAccent::new(0.12, 0.20, 40.0);

    for (label, raw) in [
        ("neon_magenta", neon_magenta),
        ("neon_cyan", neon_cyan),
        ("near_black", near_black),
    ] {
        let harmonized = theme::harmonize_artwork_accent(raw, 0.85);
        assert_valid_color(harmonized, label);
        assert!((harmonized.a - 0.85).abs() < 1e-5);
        assert!(
            srgb_channel_spread(harmonized) < 0.30,
            "{label} remained too saturated after harmonization: {harmonized:?} (sRGB spread={:.3})",
            srgb_channel_spread(harmonized)
        );
        // Readable lightness floor/ceiling (OKLCH L in 0.66..=0.76 -> linear luminance ~0.26..=0.56).
        let luma = 0.2126 * harmonized.r + 0.7152 * harmonized.g + 0.0722 * harmonized.b;
        assert!(
            (0.20..=0.62).contains(&luma),
            "{label} harmonized luminance {luma:.3} outside quiet gallery band"
        );
    }
}

#[test]
fn harmonize_calendar_color_softens_raw_eventkit_primaries_toward_warm_stone() {
    let raw_colors = [
        CalendarColor::DEFAULT_BLUE,
        CalendarColor::DEFAULT_PURPLE,
        CalendarColor::DEFAULT_ORANGE,
        CalendarColor::DEFAULT_GREEN,
    ];

    for raw in raw_colors {
        let muted = theme::harmonize_calendar_color(raw);
        assert_valid_color(muted, "calendar_color");
        assert!(
            srgb_channel_spread(muted) < 0.50,
            "calendar color {raw:?} remained too harsh: {muted:?} (sRGB spread={:.3})",
            srgb_channel_spread(muted)
        );
    }
}
