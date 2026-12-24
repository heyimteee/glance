//! Red-first tests for the pure `glance-design` foundation (#131/#132).

use glance_design::geometry::{Insets, Point, Rect, Size};
use glance_design::icon::IconId;
use glance_design::motion::{
    CaSpringParams, MotionContext, MotionKind, MotionSpec, REDUCED_MOTION_FEEDBACK_SECS,
    SpringPhysics,
};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{
    ColorRole, REQUIRED_CONTRAST_PAIRS, Rgb, Rgba, ThemeMode, TokenTable, TypeRole, radius_card,
    radius_chip, radius_control, radius_pill, radius_tile, type_spec,
};

#[test]
fn every_required_contrast_pair_meets_wcag_in_dark_and_light() {
    assert!(!REQUIRED_CONTRAST_PAIRS.is_empty());
    for table in [TokenTable::dark(), TokenTable::light()] {
        for &(fg, bg, minimum) in REQUIRED_CONTRAST_PAIRS {
            let a = table.color(fg);
            let b = table.color(bg);
            let ratio = a.contrast_ratio(b);
            assert!(
                ratio >= minimum,
                "theme {:?} pair {:?}/{:?} ratio {ratio:.3} < {minimum}",
                table.mode,
                fg,
                bg
            );
            assert!(ratio.is_finite(), "contrast must be finite");
        }
        assert!(
            table.validate().is_ok(),
            "theme {:?} must validate",
            table.mode
        );
    }
    assert_eq!(TokenTable::for_mode(ThemeMode::Dark).mode, ThemeMode::Dark);
    assert_eq!(
        TokenTable::for_mode(ThemeMode::Light).mode,
        ThemeMode::Light
    );
}

#[test]
fn token_metrics_are_finite_positive_and_typography_scales_monotonically() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let table = TokenTable::for_mode(mode);
        assert!(table.validate().is_ok());
        for role in [
            ColorRole::Background,
            ColorRole::Surface,
            ColorRole::Ink,
            ColorRole::Accent,
        ] {
            let rgba: Rgba = table.rgba(role);
            assert!(rgba.a > 0.0 && rgba.a.is_finite());
        }
    }
    let roles = [
        TypeRole::Display,
        TypeRole::Title,
        TypeRole::Heading,
        TypeRole::Body,
        TypeRole::Caption,
    ];
    let mut last = f32::MIN;
    for role in roles {
        let spec = glance_design::tokens::type_spec(role);
        assert!(spec.size_pt.is_finite() && spec.size_pt > 0.0);
        assert!(spec.line_height_pt.is_finite() && spec.line_height_pt > 0.0);
        assert!(
            spec.size_pt <= last || last == f32::MIN,
            "type scale must not grow downward"
        );
        last = spec.size_pt;
    }
    assert!(glance_design::tokens::spacing(0) >= 0.0);
    assert!(glance_design::tokens::spacing(4) > glance_design::tokens::spacing(0));
    assert!(glance_design::tokens::radius_control() > 0.0);
    assert!(glance_design::tokens::radius_card() >= glance_design::tokens::radius_control());
    let rgb = Rgb::new(0x12, 0x34, 0x56);
    let rgba = Rgba::from_rgb(rgb, 0.5);
    assert_eq!(rgba.rgb(), rgb);
    assert!(Rgb::new(0, 0, 0).relative_luminance() <= Rgb::new(255, 255, 255).relative_luminance());
}

#[test]
fn every_typography_role_resolves_from_the_one_table_and_radii_are_ordered() {
    for role in TypeRole::ALL {
        let spec = type_spec(role);
        assert!(
            spec.size_pt.is_finite() && spec.size_pt > 0.0,
            "{role:?} size"
        );
        assert!(
            spec.line_height_pt.is_finite() && spec.line_height_pt >= spec.size_pt,
            "{role:?} line height"
        );
        assert!(
            spec.tracking.is_finite(),
            "{role:?} tracking must be finite"
        );
        assert!(
            matches!(spec.weight, 400 | 500 | 600 | 700),
            "{role:?} weight {} is not a supported token weight",
            spec.weight
        );
    }
    // Readout roles are the only tabular/monospaced entries.
    assert!(type_spec(TypeRole::Metric).mono);
    assert!(type_spec(TypeRole::StatValue).mono);
    assert!(type_spec(TypeRole::Value).mono);
    assert!(!type_spec(TypeRole::RowTitle).mono);
    assert!(radius_control() > 0.0);
    assert!(radius_chip() > 0.0);
    assert!(radius_control() <= radius_tile());
    assert!(radius_tile() <= radius_card());
    assert!(radius_card() <= radius_pill());
}

#[test]
fn monochrome_studio_palette_anchors_match_the_shipped_settings_tokens() {
    let dark = TokenTable::dark();
    assert_eq!(dark.color(ColorRole::Background), Rgb::new(10, 10, 10));
    assert_eq!(dark.color(ColorRole::Sidebar), Rgb::new(7, 7, 7));
    assert_eq!(dark.color(ColorRole::Surface), Rgb::new(20, 20, 20));
    assert_eq!(dark.color(ColorRole::Accent), Rgb::new(169, 199, 220));
    assert_eq!(dark.color(ColorRole::Ink), Rgb::new(242, 242, 242));
    // One collapsed tertiary ink value for every dark surface.
    assert_eq!(dark.color(ColorRole::InkSubtle), Rgb::new(143, 143, 143));
    let light = TokenTable::light();
    assert_eq!(light.color(ColorRole::Background), Rgb::new(245, 245, 245));
    assert_eq!(light.color(ColorRole::Accent), Rgb::new(63, 116, 146));
    assert_eq!(light.color(ColorRole::Success), Rgb::new(52, 107, 74));
    assert_eq!(light.color(ColorRole::Warning), Rgb::new(128, 92, 36));
    for mode in ThemeMode::ALL {
        assert_eq!(
            mode.label(),
            match mode {
                ThemeMode::Dark => "dark",
                ThemeMode::Light => "light",
            }
        );
        for role in ColorRole::ALL {
            let components = TokenTable::for_mode(mode).rgba(role).components();
            assert!(
                components
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            );
        }
    }
    // Straight-alpha compositing rounds to the opaque sRGB token space.
    let wash = Rgba::from_rgb(Rgb::new(0, 0, 0), 0.5);
    assert_eq!(wash.over(Rgb::new(255, 255, 255)), Rgb::new(128, 128, 128));
}

#[test]
fn spring_physics_ca_conversion_matches_exact_math() {
    let physics = SpringPhysics {
        duration: 0.5,
        bounce: 0.2,
    };
    let ca: CaSpringParams = physics.ca();
    let omega = std::f64::consts::TAU / 0.5;
    let stiffness = omega * omega;
    let zeta = 1.0 - 0.2f64;
    let damping = 2.0 * zeta * omega;
    assert!((ca.mass - 1.0).abs() < 1e-9);
    assert!((ca.stiffness - stiffness).abs() < 1e-9);
    assert!((ca.damping - damping).abs() < 1e-9);
    assert!(ca.initial_velocity.abs() < 1e-12);
    for kind in MotionKind::ALL {
        for reduce in [false, true] {
            let ctx = MotionContext::new(reduce);
            let spec: MotionSpec = kind.spec(&ctx);
            assert!(spec.duration.is_finite() && spec.duration > 0.0);
            assert!(spec.travel_scale.is_finite() && (0.0..=1.0).contains(&spec.travel_scale));
            assert_eq!(spec.reduced_motion, reduce);
            let params = kind.ca_spring(&ctx);
            assert!(params.mass > 0.0);
            assert!(params.stiffness > 0.0);
            assert!(params.damping > 0.0);
            assert!(params.stiffness.is_finite() && params.damping.is_finite());
        }
    }
    let reduced = MotionContext::new(true);
    let normal = MotionContext::new(false);
    let rs = MotionKind::NotchEnter.spec(&reduced);
    assert_eq!(rs.duration, REDUCED_MOTION_FEEDBACK_SECS);
    assert_eq!(rs.travel_scale, 0.0);
    assert!(MotionKind::NotchEnter.spec(&normal).travel_scale > 0.0);
    assert!(rs.reduced_motion);
    for kind in MotionKind::ALL {
        let rs = kind.spec(&reduced);
        assert_eq!(rs.duration, REDUCED_MOTION_FEEDBACK_SECS);
        assert_eq!(rs.travel_scale, 0.0);
    }
}

#[test]
fn notch_silhouette_containment_handles_concave_shoulders_and_rounded_bottom() {
    let bounds = Rect::new(0.0, 0.0, 480.0, 180.0);
    let dims = NotchShapeDims {
        core_width: 240.0,
        height: 180.0,
        top_corner_radius: 28.0,
        bottom_corner_radius: 32.0,
    };
    let notch = Shape::NotchSilhouette(dims);
    assert!(
        notch.contains(bounds, Point::new(240.0, 90.0)),
        "center interior is inside"
    );
    assert!(
        notch.contains(bounds, Point::new(240.0, 20.0)),
        "core interior is inside"
    );
    // Concave top shoulders are click-through (outside the silhouette).
    assert!(
        !notch.contains(bounds, Point::new(4.0, 4.0)),
        "top-left shoulder is outside"
    );
    assert!(
        !notch.contains(bounds, Point::new(476.0, 4.0)),
        "top-right shoulder is outside"
    );
    // Rounded bottom corner exteriors are outside.
    assert!(
        !notch.contains(bounds, Point::new(2.0, 178.0)),
        "bottom-left corner exterior is outside"
    );
    assert!(
        !notch.contains(bounds, Point::new(478.0, 178.0)),
        "bottom-right corner exterior is outside"
    );
    // Bounding-box outside is outside.
    assert!(!notch.contains(bounds, Point::new(-1.0, 90.0)));
    assert!(!notch.contains(bounds, Point::new(481.0, 90.0)));
    assert!(!notch.contains(bounds, Point::new(240.0, 181.0)));

    let rounded = Shape::RoundedRect { radius: 24.0 };
    assert!(rounded.contains(bounds, Point::new(240.0, 90.0)));
    assert!(rounded.contains(bounds, Point::new(10.0, 10.0)));
    assert!(!rounded.contains(bounds, Point::new(0.5, 0.5)));
    assert!(!rounded.contains(bounds, Point::new(479.5, 179.5)));
    assert!(!rounded.contains(bounds, Point::new(500.0, 10.0)));
    let rect = Shape::Rect;
    assert!(rect.contains(bounds, Point::new(0.0, 0.0)));
    assert!(!rect.contains(bounds, Point::new(-0.1, 0.0)));
}

#[test]
fn geometry_and_icons_are_finite_and_consistent() {
    let r = Rect::new(10.0, 20.0, 100.0, 60.0);
    assert!(r.is_finite_non_negative());
    assert!(r.contains(Point::new(10.0, 20.0)));
    assert!(r.contains(Point::new(110.0, 80.0)));
    assert!(!r.contains(Point::new(110.1, 80.0)));
    assert!(r.intersects(&Rect::new(50.0, 50.0, 200.0, 200.0)));
    assert!(!r.intersects(&Rect::new(120.0, 0.0, 10.0, 10.0)));
    let inset = r.inset(Insets::uniform(10.0));
    assert_eq!(inset, Rect::new(20.0, 30.0, 80.0, 40.0));
    assert_eq!(r.center(), Point::new(60.0, 50.0));
    assert_eq!(r.size(), Size::new(100.0, 60.0));
    assert!(Size::new(10.0, 10.0).is_finite_non_negative());
    assert!(!Size::new(f32::NAN, 10.0).is_finite_non_negative());
    assert!(!Rect::new(0.0, 0.0, -1.0, 5.0).is_finite_non_negative());
    let mut symbols = std::collections::BTreeSet::new();
    for icon in IconId::ALL {
        let name = icon.sf_symbol();
        assert!(!name.is_empty(), "every icon maps to an SF Symbol");
        assert!(symbols.insert(name), "symbol {name} must not be duplicated");
    }
    let _ = IconId::Settings.sf_symbol();
}
