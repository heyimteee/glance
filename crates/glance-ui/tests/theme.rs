use glance_core::calendar::CalendarColor;
use glance_core::media::OklchAccent;
use glance_ui::theme::{self, Palette};
use rune::{Color, Family};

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

/// WCAG relative luminance. Rune stores linear sRGB, so the coefficients apply directly.
fn relative_luminance(c: Color) -> f32 {
    (0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b).clamp(0.0, 1.0)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn palette_tokens(p: Palette) -> [(&'static str, Color); 19] {
    [
        ("canvas_bg", p.canvas_bg),
        ("sidebar_bg", p.sidebar_bg),
        ("surface_card", p.surface_card),
        ("surface_raised", p.surface_raised),
        ("surface_well", p.surface_well),
        ("ink_primary", p.ink_primary),
        ("ink_secondary", p.ink_secondary),
        ("ink_tertiary", p.ink_tertiary),
        ("on_accent", p.on_accent),
        ("accent", p.accent),
        ("accent_hover", p.accent_hover),
        ("accent_pressed", p.accent_pressed),
        ("status_sage", p.status_sage),
        ("status_sand", p.status_sand),
        ("status_clay", p.status_clay),
        ("hairline", p.hairline),
        ("focus", p.focus),
        ("knob", p.knob),
        ("notch_black", theme::NOTCH_BLACK),
    ]
}

#[test]
fn monochrome_palettes_are_valid_flat_and_never_neon() {
    for (appearance, p) in [("light", Palette::light()), ("dark", Palette::dark())] {
        for (name, color) in palette_tokens(p) {
            assert_valid_color(color, &format!("{appearance}.{name}"));
        }

        // Neutral surfaces stay within a narrow channel spread; only the accent and semantic
        // status inks may carry noticeable chroma.
        for (name, color) in [
            ("canvas_bg", p.canvas_bg),
            ("sidebar_bg", p.sidebar_bg),
            ("surface_card", p.surface_card),
            ("surface_raised", p.surface_raised),
            ("surface_well", p.surface_well),
            ("ink_primary", p.ink_primary),
            ("ink_secondary", p.ink_secondary),
            ("ink_tertiary", p.ink_tertiary),
        ] {
            assert!(
                srgb_channel_spread(color) < 0.12,
                "{appearance}.{name} must be a neutral gray, spread={:.3}",
                srgb_channel_spread(color)
            );
        }
        for (name, color) in [
            ("accent", p.accent),
            ("accent_hover", p.accent_hover),
            ("accent_pressed", p.accent_pressed),
            ("status_sage", p.status_sage),
            ("status_sand", p.status_sand),
            ("status_clay", p.status_clay),
        ] {
            assert!(
                srgb_channel_spread(color) < 0.55,
                "{appearance}.{name} is too saturated for Monochrome Studio, spread={:.3}",
                srgb_channel_spread(color)
            );
        }

        // One accent, three semantic inks: every status is distinct from the accent.
        assert_ne!(p.accent, p.status_sage);
        assert_ne!(p.accent, p.status_sand);
        assert_ne!(p.accent, p.status_clay);
        assert_ne!(p.status_sage, p.status_sand);
        assert_ne!(p.status_sand, p.status_clay);
    }
}

#[test]
fn monochrome_surfaces_keep_a_readable_luminance_order() {
    for (appearance, p) in [("light", Palette::light()), ("dark", Palette::dark())] {
        let lum = |c: Color| relative_luminance(c);
        let card = lum(p.surface_card);
        let canvas = lum(p.canvas_bg);
        let sidebar = lum(p.sidebar_bg);
        let raised = lum(p.surface_raised);
        let well = lum(p.surface_well);

        assert!(
            well < sidebar,
            "{appearance}: well must sit below the sidebar"
        );
        assert!(
            sidebar < canvas,
            "{appearance}: sidebar must sit below the canvas"
        );
        assert!(
            canvas < card,
            "{appearance}: cards must lift off the canvas"
        );
        assert!(
            (card - raised).abs() < 0.16,
            "{appearance}: raised fill must stay close to the card (flat, no emboss)"
        );

        // Ink recedes primary -> secondary -> tertiary.
        assert!(
            contrast(p.ink_primary, p.surface_card) > contrast(p.ink_secondary, p.surface_card),
            "{appearance}: primary ink must lead secondary ink"
        );
        assert!(
            contrast(p.ink_secondary, p.surface_card) > contrast(p.ink_tertiary, p.surface_card),
            "{appearance}: secondary ink must lead tertiary ink"
        );
    }
}

#[test]
fn monochrome_text_status_and_focus_meet_wcag_aa() {
    for (appearance, p) in [("light", Palette::light()), ("dark", Palette::dark())] {
        for (name, bg) in [
            ("canvas", p.canvas_bg),
            ("card", p.surface_card),
            ("sidebar", p.sidebar_bg),
            ("raised", p.surface_raised),
        ] {
            for (ink_name, ink) in [
                ("primary", p.ink_primary),
                ("secondary", p.ink_secondary),
                ("tertiary", p.ink_tertiary),
            ] {
                let ratio = contrast(ink, bg);
                assert!(
                    ratio >= 4.5,
                    "{appearance}.{ink_name} on {name} is {ratio:.2}:1, below WCAG AA 4.5:1"
                );
            }
        }
        assert!(
            contrast(p.ink_primary, p.surface_card) >= 7.0,
            "{appearance}: primary ink should reach AAA on cards"
        );
        for (name, accent) in [
            ("accent", p.accent),
            ("accent_hover", p.accent_hover),
            ("accent_pressed", p.accent_pressed),
        ] {
            let ratio = contrast(p.on_accent, accent);
            assert!(
                ratio >= 4.5,
                "{appearance}.{name} text contrast is {ratio:.2}:1, below 4.5:1"
            );
        }
        for (name, status) in [
            ("sage", p.status_sage),
            ("sand", p.status_sand),
            ("clay", p.status_clay),
        ] {
            for (surface, bg) in [("card", p.surface_card), ("raised", p.surface_raised)] {
                let ratio = contrast(status, bg);
                assert!(
                    ratio >= 4.5,
                    "{appearance}.{name} status on {surface} is {ratio:.2}:1, below 4.5:1"
                );
            }
        }
        let focus = contrast(p.focus, p.surface_card);
        assert!(
            focus >= 3.0,
            "{appearance}: focus ring is {focus:.2}:1, below 3:1"
        );
        let hairline = contrast(p.hairline, p.surface_card);
        assert!(
            (1.15..=2.2).contains(&hairline),
            "{appearance}: hairline {hairline:.2}:1 must be visible but quiet"
        );
    }
}

#[test]
fn palette_follows_the_system_appearance() {
    let light = Palette::for_appearance(false);
    let dark = Palette::for_appearance(true);
    assert!(!light.is_dark);
    assert!(dark.is_dark);
    assert_eq!(light, Palette::light());
    assert_eq!(dark, Palette::dark());
    assert_ne!(light.canvas_bg, dark.canvas_bg);
    assert_eq!(Palette::default(), Palette::light());
}

#[test]
fn typography_uses_system_faces_and_tabular_numbers_without_extra_font_pages() {
    let heading = theme::heading(20.0, 600.0);
    assert_eq!(heading.family, Family::Sans);
    assert_eq!(heading.size, 20.0);
    assert_eq!(heading.weight, 600.0);

    let body = theme::body(12.0, 500.0);
    assert_eq!(body.family, Family::Sans);
    assert_eq!(body.size, 12.0);

    let number = theme::number(30.0, 600.0);
    assert_eq!(number.family, Family::Sans);
    assert_eq!(number.features, "'tnum' 1");

    // No extra Rounded or Mono face pages: the notch stays lean and system-native.
    for style in [heading, body, number] {
        assert_ne!(style.family, Family::Mono);
        assert_ne!(style.family, Family::Named("SF Pro Rounded"));
    }
}

#[test]
fn settings_path_has_no_specular_emboss_glass_or_gradient_tokens() {
    let source = include_str!("../src/settings.rs");
    for banned in [
        "border_gradient",
        "box_shadow",
        "border_specular",
        "accent_platinum",
        "accent_slate",
        ".blur(",
        "Shadow",
        "linear_gradient",
        "radial_gradient",
        "surface_card()",
        "canvas_bg()",
        "ink_primary()",
    ] {
        assert!(
            !source.contains(banned),
            "the Settings path must not use `{banned}` any more"
        );
    }
    assert!(
        source.contains("Palette::for_appearance(cx.system_dark())"),
        "Settings must resolve its palette from the system appearance"
    );
    assert!(
        source.contains("cx.focus_ring"),
        "Settings must set a visible focus ring"
    );
    assert!(
        source.contains(".focusable(true)"),
        "Settings controls must be reachable from the keyboard"
    );
    assert!(
        source.contains(".label("),
        "Settings controls must expose an accessible name"
    );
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
        let luma = relative_luminance(harmonized);
        assert!(
            (0.20..=0.62).contains(&luma),
            "{label} harmonized luminance {luma:.3} outside quiet gallery band"
        );
    }
}

#[test]
fn harmonize_calendar_color_softens_raw_eventkit_primaries_toward_neutral_ink() {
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

fn composite_over(fg: Color, bg: Color) -> Color {
    let a = fg.a.clamp(0.0, 1.0);
    Color {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
}

#[test]
fn notch_surfaces_are_flat_near_black_and_meet_wcag_aa() {
    use glance_ui::theme::notch;

    let tokens = [
        ("canvas_bg", notch::canvas_bg()),
        ("surface_card", notch::surface_card()),
        ("surface_raised", notch::surface_raised()),
        ("surface_well", notch::surface_well()),
        ("ink_primary", notch::ink_primary()),
        ("ink_secondary", notch::ink_secondary()),
        ("ink_tertiary", notch::ink_tertiary()),
        ("on_accent", notch::on_accent()),
        ("accent", notch::accent()),
        ("accent_hover", notch::accent_hover()),
        ("accent_pressed", notch::accent_pressed()),
        ("status_sage", notch::status_sage()),
        ("status_sand", notch::status_sand()),
        ("status_clay", notch::status_clay()),
        ("hairline", notch::hairline()),
    ];
    for (name, color) in tokens {
        assert_valid_color(color, name);
    }

    // Near-black neutrals keep a narrow channel spread; only the glacier accent and semantic
    // status inks carry noticeable chroma.
    for (name, color) in [
        ("canvas_bg", notch::canvas_bg()),
        ("surface_card", notch::surface_card()),
        ("surface_raised", notch::surface_raised()),
        ("surface_well", notch::surface_well()),
        ("ink_primary", notch::ink_primary()),
        ("ink_secondary", notch::ink_secondary()),
        ("ink_tertiary", notch::ink_tertiary()),
    ] {
        assert!(
            srgb_channel_spread(color) < 0.12,
            "{name} must stay a neutral near-black, spread={:.3}",
            srgb_channel_spread(color)
        );
    }

    let lum = |c: Color| relative_luminance(c);
    assert!(lum(notch::surface_well()) < lum(notch::canvas_bg()));
    assert!(lum(notch::canvas_bg()) < lum(notch::surface_card()));
    assert!(lum(notch::surface_card()) < lum(notch::surface_raised()));

    for (surface_name, surface) in [
        ("canvas", notch::canvas_bg()),
        ("card", notch::surface_card()),
        ("raised", notch::surface_raised()),
        ("well", notch::surface_well()),
    ] {
        for (ink_name, ink) in [
            ("primary", notch::ink_primary()),
            ("secondary", notch::ink_secondary()),
            ("tertiary", notch::ink_tertiary()),
        ] {
            let ratio = contrast(ink, surface);
            assert!(
                ratio >= 4.5,
                "notch {ink_name} on {surface_name} is {ratio:.2}:1, below WCAG AA"
            );
        }
    }
    assert!(
        contrast(notch::ink_primary(), notch::surface_card()) >= 7.0,
        "notch primary ink should reach AAA on cards"
    );
    for (name, accent) in [
        ("accent", notch::accent()),
        ("accent_hover", notch::accent_hover()),
        ("accent_pressed", notch::accent_pressed()),
    ] {
        let ratio = contrast(notch::on_accent(), accent);
        assert!(
            ratio >= 4.5,
            "notch on_accent over {name} is {ratio:.2}:1, below 4.5:1"
        );
    }
    for (name, status) in [
        ("sage", notch::status_sage()),
        ("sand", notch::status_sand()),
        ("clay", notch::status_clay()),
    ] {
        let ratio = contrast(status, notch::surface_card());
        assert!(
            ratio >= 4.5,
            "notch {name} status on a card is {ratio:.2}:1, below 4.5:1"
        );
    }
    let hairline = contrast(
        composite_over(notch::hairline(), notch::surface_card()),
        notch::surface_card(),
    );
    assert!(
        (1.15..=3.0).contains(&hairline),
        "notch hairline {hairline:.2}:1 must be visible but quiet"
    );
}

#[test]
fn notch_surfaces_have_no_specular_emboss_glass_or_gradient_treatment() {
    for (name, source) in [
        ("music", include_str!("../src/music.rs")),
        ("calendar_strip", include_str!("../src/calendar_strip.rs")),
        ("shelf", include_str!("../src/shelf.rs")),
        ("battery", include_str!("../src/battery.rs")),
        ("notch_shell", include_str!("../src/notch_shell.rs")),
    ] {
        for banned in [
            "border_gradient",
            "box_shadow",
            "border_specular",
            "accent_platinum",
            "accent_slate",
            "ink_inverse",
            "notch_card_fill",
            "notch_well_fill",
            "radial_gradient",
            "linear_gradient",
            ".clip_rounded(",
            ".clip_corners(",
            "Transition::opacity",
        ] {
            assert!(
                !source.contains(banned),
                "{name}.rs must not use the old `{banned}` treatment"
            );
        }
    }

    // `tx.blur()` in the shell is a text-layout invalidation, not a visual blur pass.
    for (name, source) in [
        ("music", include_str!("../src/music.rs")),
        ("calendar_strip", include_str!("../src/calendar_strip.rs")),
        ("shelf", include_str!("../src/shelf.rs")),
        ("battery", include_str!("../src/battery.rs")),
    ] {
        assert!(
            !source.contains(".blur("),
            "{name}.rs must not allocate a visual blur pass"
        );
    }

    // The outer silhouette is still the one deliberate hardware-black token.
    let shell = include_str!("../src/notch_shell.rs");
    assert!(shell.contains("theme::NOTCH_BLACK"));
}

#[test]
fn media_time_style_matches_the_rune_fallback_font_and_accent() {
    let style = theme::media_time_style();
    assert_eq!(style.font_family, "System Font");
    assert_eq!(style.font_size, 9.5);
    assert_eq!(style.font_weight, 500.0);
    assert_eq!(
        style.elapsed_color,
        theme::to_srgb(theme::notch::ink_secondary())
    );
    assert_eq!(
        style.duration_color,
        theme::to_srgb(theme::notch::ink_tertiary())
    );
    assert_eq!(style.fill_color, theme::to_srgb(theme::notch::accent()));
    assert_eq!(style.thumb_color, theme::to_srgb(theme::notch::accent()));
    assert_eq!(style.track_height, 2.0);
    assert_eq!(style.thumb_size, 6.0);
    assert_eq!(style.corner_radius, 1.0);
}

#[test]
fn compact_media_time_style_uses_the_shared_spectrum_height_and_paused_ink() {
    let style = theme::compact_media_time_style();
    assert_eq!(
        style.bar_height,
        glance_core::media_time::COMPACT_SPECTRUM_HEIGHT,
        "the compact native bars must share the Rune spectrum's 13 pt column"
    );
    let source = include_str!("../src/theme.rs");
    assert!(
        source.contains("bar_height: COMPACT_SPECTRUM_HEIGHT"),
        "the compact style must derive its bar height from the shared spectrum constant, \
         never a second literal that can drift"
    );
    assert_eq!(style.bar_color, theme::to_srgb(theme::notch::accent()));
    assert_eq!(
        style.paused_bar_color,
        theme::to_srgb(theme::notch::ink_tertiary().alpha(0.70)),
        "paused bars use ink_tertiary at alpha 0.70"
    );
    assert_eq!(style.bar_width, 2.5);
    assert_eq!(style.bar_stride, 4.5);
    assert_eq!(style.bar_corner_radius, 1.25);
}
