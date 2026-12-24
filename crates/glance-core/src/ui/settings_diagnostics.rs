//! Bounded diagnostic event for native Settings structural invariant failures.
//!
//! A clean commit emits nothing. The first observation of a given violation set emits one
//! `settings.invariants` event whose fields are capped in count and length, so a persistently
//! broken page cannot fill the rotated diagnostic log. The harness observes the same
//! [`InvariantViolation`] list directly and fails its run.

use std::collections::BTreeSet;

use crate::diag::{self, Level};
use crate::ui::invariants::InvariantViolation;

/// Lifecycle event that triggered a layout + invariants pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsCheckReason {
    Build,
    Switch,
    Revision,
    Resize,
    Appearance,
    FirstFrame,
}

impl SettingsCheckReason {
    /// Stable label used in the diagnostic event.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Switch => "switch",
            Self::Revision => "revision",
            Self::Resize => "resize",
            Self::Appearance => "appearance",
            Self::FirstFrame => "first-frame",
        }
    }
}

/// The stable event code a support report greps for.
pub const SETTINGS_INVARIANTS_EVENT: &str = "settings.invariants";
/// Most violation fields carried by one event.
pub const MAX_VIOLATION_FIELDS: usize = 8;
/// Longest single violation field, in characters.
pub const MAX_VIOLATION_CHARS: usize = 160;

/// Coalesces invariant failures into one bounded diagnostic event per distinct set.
#[derive(Debug, Default)]
pub struct SettingsDiagnostics {
    last_signature: Option<String>,
}

impl SettingsDiagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Notes one lifecycle check. Returns `true` when a diagnostic event was emitted.
    pub fn note(&mut self, reason: &'static str, violations: &[InvariantViolation]) -> bool {
        if violations.is_empty() {
            return false;
        }
        let signature = violation_signature(violations);
        if self.last_signature.as_deref() == Some(signature.as_str()) {
            return false;
        }
        emit_bounded(reason, violations);
        self.last_signature = Some(signature);
        true
    }

    /// Clears coalescing state (for example after a page switch or close).
    pub fn reset(&mut self) {
        self.last_signature = None;
    }
}

/// Stable bounded signature for one violation set: sorted rule names plus the count.
pub fn violation_signature(violations: &[InvariantViolation]) -> String {
    let rules: BTreeSet<&'static str> = violations.iter().map(InvariantViolation::rule).collect();
    let mut signature = format!("count={}", violations.len());
    for rule in rules {
        signature.push(' ');
        signature.push_str(rule);
    }
    signature
}

/// Emits one bounded `settings.invariants` event.
pub fn emit_bounded(reason: &'static str, violations: &[InvariantViolation]) {
    let rules: BTreeSet<&'static str> = violations.iter().map(InvariantViolation::rule).collect();
    let rules_field = rules.into_iter().collect::<Vec<_>>().join(",");
    let mut event = diag::event(Level::Warn, SETTINGS_INVARIANTS_EVENT)
        .field("reason", reason)
        .field("count", violations.len())
        .field("rules", rules_field)
        .field("truncated", violations.len() > MAX_VIOLATION_FIELDS);
    for violation in violations.iter().take(MAX_VIOLATION_FIELDS) {
        event = event.field("violation", bounded_text(&violation.to_string()));
    }
    event.emit();
}

fn bounded_text(text: &str) -> String {
    if text.chars().count() <= MAX_VIOLATION_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MAX_VIOLATION_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::SettingsTab;
    use crate::settings_geometry::GeometryViolationKind;

    fn violation(index: usize) -> InvariantViolation {
        InvariantViolation::SettingsCompleteness {
            tab: SettingsTab::General,
            row: Some(format!("row-{index}")),
            kind: GeometryViolationKind::Missing,
            detail: "x".repeat(400),
        }
    }

    #[test]
    fn bounded_text_caps_at_the_limit() {
        let capped = bounded_text(&"a".repeat(1000));
        assert_eq!(capped.chars().count(), MAX_VIOLATION_CHARS + 1);
        assert!(capped.ends_with('…'));
    }

    #[test]
    fn signature_is_order_independent_and_counts_all_violations() {
        let a = violation(0);
        let b = violation(1);
        assert_eq!(
            violation_signature(&[a.clone(), b.clone()]),
            violation_signature(&[b, a])
        );
    }
}
