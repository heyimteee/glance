//! Ticket #27: one motion language. Speeds scale every named spring and the presentation
//! durations together; Reduce Motion replaces travel with instant/short feedback.

use glance_core::motion::{
    MOTION_SPEED_MAX, MOTION_SPEED_MIN, MotionSpec, MotionSpeed, MotionSpeedTier, Spring,
};

fn approx(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn motion_speed_defaults_to_balanced_and_clamps_to_the_supported_range() {
    let default = MotionSpeed::default();
    assert_eq!(default.get(), 1.0);
    assert_eq!(default.tier(), MotionSpeedTier::Balanced);

    assert_eq!(MotionSpeed::new(0.1).get(), MOTION_SPEED_MIN);
    assert_eq!(MotionSpeed::new(MOTION_SPEED_MIN).get(), 0.5);
    assert_eq!(MotionSpeed::new(MOTION_SPEED_MAX).get(), 2.0);
    assert_eq!(MotionSpeed::new(9.0).get(), MOTION_SPEED_MAX);
    assert_eq!(
        MotionSpeed::new(f32::NAN).get(),
        1.0,
        "a non-finite stored speed falls back to Balanced"
    );
}

#[test]
fn calm_balanced_and_snappy_are_exact_detents() {
    assert_eq!(MotionSpeedTier::ALL.len(), 3);
    assert_eq!(MotionSpeedTier::Calm.speed(), 0.5);
    assert_eq!(MotionSpeedTier::Balanced.speed(), 1.0);
    assert_eq!(MotionSpeedTier::Snappy.speed(), 2.0);

    for tier in MotionSpeedTier::ALL {
        assert_eq!(MotionSpeed::new(tier.speed()).tier(), tier);
    }

    assert_eq!(MotionSpeed::new(0.7).tier(), MotionSpeedTier::Calm);
    assert_eq!(MotionSpeed::new(1.4).tier(), MotionSpeedTier::Balanced);
    assert_eq!(MotionSpeed::new(1.8).tier(), MotionSpeedTier::Snappy);
}

#[test]
fn every_named_spring_and_duration_scales_with_speed() {
    let calm = MotionSpec::from_speed(MotionSpeed::new(0.5));
    let balanced = MotionSpec::from_speed(MotionSpeed::new(1.0));
    let snappy = MotionSpec::from_speed(MotionSpeed::new(2.0));

    let base_springs = [
        (
            "notch_enter",
            balanced.notch_enter.duration,
            calm.notch_enter.duration,
            snappy.notch_enter.duration,
        ),
        (
            "notch_exit",
            balanced.notch_exit.duration,
            calm.notch_exit.duration,
            snappy.notch_exit.duration,
        ),
        (
            "content_reveal",
            balanced.content_reveal.duration,
            calm.content_reveal.duration,
            snappy.content_reveal.duration,
        ),
        (
            "compact_pill",
            balanced.compact_pill.duration,
            calm.compact_pill.duration,
            snappy.compact_pill.duration,
        ),
        (
            "tab_capsule",
            balanced.tab_capsule.duration,
            calm.tab_capsule.duration,
            snappy.tab_capsule.duration,
        ),
        (
            "control",
            balanced.control.duration,
            calm.control.duration,
            snappy.control.duration,
        ),
        (
            "toggle",
            balanced.toggle.duration,
            calm.toggle.duration,
            snappy.toggle.duration,
        ),
        (
            "settings_tab",
            balanced.settings_tab.duration,
            calm.settings_tab.duration,
            snappy.settings_tab.duration,
        ),
        (
            "drop_zone",
            balanced.drop_zone.duration,
            calm.drop_zone.duration,
            snappy.drop_zone.duration,
        ),
        (
            "shelf_card",
            balanced.shelf_card.duration,
            calm.shelf_card.duration,
            snappy.shelf_card.duration,
        ),
        (
            "calendar_selection",
            balanced.calendar_selection.duration,
            calm.calendar_selection.duration,
            snappy.calendar_selection.duration,
        ),
        (
            "media_spectrum",
            balanced.media_spectrum.duration,
            calm.media_spectrum.duration,
            snappy.media_spectrum.duration,
        ),
    ];

    for (name, balanced, calm, snappy) in base_springs {
        assert!(
            balanced.is_finite() && balanced > 0.0,
            "{name}: balanced spring must be positive"
        );
        approx(f64::from(calm), f64::from(balanced) * 2.0);
        approx(f64::from(snappy), f64::from(balanced) * 0.5);
    }

    // The presentation gates are part of the same spec, not hard-coded in the shell. The
    // first-frame content path has no mount gate at any speed; its reveal is content_reveal.
    approx(calm.content_mount_delay_secs, 0.0);
    approx(balanced.content_mount_delay_secs, 0.0);
    approx(snappy.content_mount_delay_secs, 0.0);
    approx(calm.collapse_settle_secs, 0.52);
    approx(balanced.collapse_settle_secs, 0.26);
    approx(snappy.collapse_settle_secs, 0.13);
    approx(calm.spectrum_burst_secs, 3.6);
    approx(balanced.spectrum_burst_secs, 1.8);
    approx(snappy.spectrum_burst_secs, 0.9);
    approx(calm.spectrum_settle_blend_secs, 0.70);
    approx(balanced.spectrum_settle_blend_secs, 0.35);
    approx(snappy.spectrum_settle_blend_secs, 0.175);

    assert!((calm.notch_enter.bounce - balanced.notch_enter.bounce).abs() < f32::EPSILON);
    assert!((snappy.control.bounce - balanced.control.bounce).abs() < f32::EPSILON);
}

// REG-127: see docs/regressions.md
#[test]
fn reduce_motion_removes_large_travel_and_keeps_short_controls() {
    let reduced = MotionSpec::resolved(MotionSpeed::new(2.0), true);

    assert!(reduced.is_reduced());
    assert!(!reduced.speed_control_enabled());
    assert_eq!(reduced.notch_enter, Spring::NONE);
    assert_eq!(reduced.notch_exit, Spring::NONE);
    assert_eq!(reduced.compact_pill, Spring::NONE);
    assert_eq!(reduced.tab_capsule, Spring::NONE);
    assert_eq!(reduced.drop_zone, Spring::NONE);

    for (name, spring) in [
        ("content_reveal", reduced.content_reveal),
        ("control", reduced.control),
        ("toggle", reduced.toggle),
        ("settings_tab", reduced.settings_tab),
        ("shelf_card", reduced.shelf_card),
        ("calendar_selection", reduced.calendar_selection),
        ("media_spectrum", reduced.media_spectrum),
    ] {
        assert!(
            spring.duration <= 0.15,
            "{name}: Reduce Motion must keep only a short feedback spring, got {}s",
            spring.duration
        );
    }

    assert_eq!(reduced.content_mount_delay_secs, 0.0);
    assert_eq!(reduced.collapse_settle_secs, 0.0);
    assert!(
        reduced.spectrum_burst_secs <= 0.15,
        "Reduce Motion settles the equalizer immediately"
    );
    assert_eq!(reduced.spectrum_settle_blend_secs, 0.0);

    assert!(
        MotionSpec::resolved(MotionSpeed::new(2.0), false).speed_control_enabled(),
        "the speed control is only disabled under Reduce Motion"
    );
}

#[test]
fn spring_owns_its_duration_bounce_fields_and_none_constant() {
    let spring = Spring::new(0.36, 0.04);
    assert_eq!(
        spring,
        Spring {
            duration: 0.36,
            bounce: 0.04,
        }
    );
    assert_eq!(spring.duration, 0.36);
    assert_eq!(spring.bounce, 0.04);
    assert_eq!(
        Spring::NONE,
        Spring {
            duration: 1e-6,
            bounce: 0.0,
        }
    );
    assert_eq!(
        format!("{spring:?}"),
        "Spring { duration: 0.36, bounce: 0.04 }"
    );
}

#[test]
fn motion_speed_labels_conversions_and_spec_identity_are_covered() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    assert_eq!(MotionSpeedTier::Calm.label(), "Calm");
    assert_eq!(MotionSpeedTier::Balanced.label(), "Balanced");
    assert_eq!(MotionSpeedTier::Snappy.label(), "Snappy");
    let speed = MotionSpeed::from(0.5f32);
    assert_eq!(speed, MotionSpeed::from(MotionSpeedTier::Calm));
    assert_eq!(f32::from(speed), 0.5);
    let mut a = DefaultHasher::new();
    let mut b = DefaultHasher::new();
    speed.hash(&mut a);
    MotionSpeed::new(0.5).hash(&mut b);
    assert_eq!(a.finish(), b.finish());

    let standard = MotionSpec::standard();
    assert_eq!(standard.speed(), MotionSpeed::DEFAULT);
    assert!(!standard.is_reduced());
    assert!(standard.speed_control_enabled());
    let reduced = MotionSpec::resolved(MotionSpeed::DEFAULT, true);
    assert!(reduced.is_reduced());
    assert!(!reduced.speed_control_enabled());
}
