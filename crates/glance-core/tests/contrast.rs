//! WCAG audit for every native Settings rendering pairing (#197: one token table).
//!
//! Expected values come from WCAG 2.1 (4.5:1 text, 3:1 large text and state-conveying non-text
//! UI), not from the implementation: the test fails on any pairing whose measured ratio is below
//! the documented threshold for its element/state.

use glance_core::contrast::{Element, contrast_failures, settings_pairings};
use glance_design::tokens::{ColorRole, ThemeMode, TokenTable};

// REG-064: see docs/regressions.md
#[test]
fn every_settings_pairing_meets_wcag_in_both_appearances() {
    let pairings = settings_pairings();
    assert!(
        pairings.len() >= 80,
        "the audit must cover the full state matrix"
    );
    for mode in ThemeMode::ALL {
        assert!(
            pairings.iter().any(|p| p.mode == mode),
            "{} pairings",
            mode.label()
        );
    }
    for element in [
        Element::Text,
        Element::LargeText,
        Element::NonText,
        Element::Decorative,
    ] {
        assert!(
            pairings.iter().any(|p| p.element == element),
            "missing {element:?} coverage"
        );
    }

    if std::env::var_os("GLANCE_CONTRAST_REPORT").is_some() {
        for pairing in &pairings {
            eprintln!(
                "PAIR,{},{},{:?},{:.2},{:.1},{}",
                pairing.control,
                pairing.state,
                pairing.mode,
                pairing.ratio(),
                pairing.element.minimum(),
                if pairing.passes() { "pass" } else { "FAIL" }
            );
        }
    }
    let failures = contrast_failures();
    let mut report = String::new();
    for pairing in &failures {
        use std::fmt::Write as _;
        report
            .write_fmt(format_args!(
                "{:<52} fg={:.3?} bg={:.3?} ratio={:.2} minimum={:.1}\n",
                pairing.label(),
                pairing.effective_foreground(),
                pairing.background,
                pairing.ratio(),
                pairing.element.minimum()
            ))
            .expect("format into String");
    }
    assert!(
        failures.is_empty(),
        "{} unreadable Settings pairings:\n{report}",
        failures.len()
    );
}

#[test]
fn token_tables_validate_and_report_token_invariants_clean_in_both_modes() {
    for mode in ThemeMode::ALL {
        let table = TokenTable::for_mode(mode);
        assert!(
            table.validate().is_ok(),
            "{} token table must validate: {:?}",
            mode.label(),
            table.validate()
        );
        for role in ColorRole::ALL {
            let components = table.rgba(role).components();
            assert!(
                components
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
                "{} {role:?} components must be normalized",
                mode.label()
            );
        }
    }
    // The shared token rule in the UI invariants sees the same one table.
    use glance_core::settings::SettingsModel;
    use glance_core::ui::{check_invariants, settings_general_view};
    use glance_design::geometry::Size;
    use glance_design::motion::MotionContext;
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let view = settings_general_view(&model, &motion);
    let tree = glance_core::ui::LayoutEngine::new().layout(&view, Size::new(720.0, 620.0), 1);
    let violations = check_invariants(&tree, &motion, None);
    assert!(
        violations
            .iter()
            .all(|violation| violation.rule() != "tokens"),
        "token invariants must report zero violations: {violations:?}"
    );
}
