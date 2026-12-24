//! Settings invariant failures are logged once as one bounded diagnostic event.

use std::fs;

use glance_core::diag::{self, Config};
use glance_core::platform::SettingsTab;
use glance_core::settings_geometry::GeometryViolationKind;
use glance_core::ui::{InvariantViolation, MAX_VIOLATION_FIELDS, SettingsDiagnostics};

fn violation(index: usize) -> InvariantViolation {
    InvariantViolation::SettingsCompleteness {
        tab: SettingsTab::General,
        row: Some(format!("row-{index}")),
        kind: GeometryViolationKind::OutsideDocument,
        detail: "d".repeat(400),
    }
}

#[test]
fn settings_invariant_failures_log_once_as_a_bounded_event() {
    let dir = std::env::temp_dir().join(format!(
        "glance-core-settings-invariants-{}",
        std::process::id()
    ));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("Glance.log");
    assert!(diag::start(Config::new(&path)));

    let mut diagnostics = SettingsDiagnostics::new();
    let violations: Vec<InvariantViolation> = (0..20).map(violation).collect();

    // A clean check emits nothing; the same violation set emits one event; repeating it emits
    // nothing; a different set emits one more event.
    assert!(!diagnostics.note("build", &[]));
    assert!(diagnostics.note("resize", &violations));
    assert!(!diagnostics.note("resize", &violations));
    assert!(!diagnostics.note("appearance", &violations));
    let mut changed = violations.clone();
    changed.push(violation(99));
    assert!(diagnostics.note("first-frame", &changed));
    assert!(diag::flush(std::time::Duration::from_secs(2)));

    let log = fs::read_to_string(&path).expect("read log");
    let lines: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(" code=settings.invariants "))
        .collect();
    assert_eq!(lines.len(), 2, "expected exactly two events:\n{log}");
    let first = lines[0];
    assert!(first.contains("reason=resize"), "{first}");
    assert!(first.contains("count=20"), "{first}");
    assert!(first.contains("rules=settings-completeness"), "{first}");
    assert!(first.contains("truncated=true"), "{first}");
    let field_count = first.matches(" violation=").count();
    assert_eq!(field_count, MAX_VIOLATION_FIELDS, "{first}");
    assert!(
        first.len() < 4_096,
        "bounded event must stay small, got {} bytes",
        first.len()
    );
    fs::remove_dir_all(&dir).ok();
}
