//! WCAG audit for every native Settings rendering pairing.
//!
//! Expected values come from WCAG 2.1 (4.5:1 text, 3:1 large text and state-conveying non-text
//! UI), not from the implementation: the test fails on any pairing whose measured ratio is below
//! the documented threshold for its element/state.

use glance_core::contrast::{Appearance, Element, contrast_failures, settings_pairings};

// REG-064: see docs/regressions.md
#[test]
fn every_settings_pairing_meets_wcag_in_both_appearances() {
    let pairings = settings_pairings();
    assert!(
        pairings.len() >= 80,
        "the audit must cover the full state matrix"
    );
    for appearance in Appearance::ALL {
        assert!(
            pairings.iter().any(|p| p.appearance == appearance),
            "{} pairings",
            appearance.label()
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
                pairing.appearance,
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
