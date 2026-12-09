//! Subsystem startup health (#119, audit 02-F2): every subsystem reports one
//! `subsystem.health` diagnostic event at startup, an injected install failure is
//! recorded as Failed at error level, and the remaining subsystems still start.
//!
//! The diagnostic logger is process-wide, so this binary serialises its tests on
//! one lock and only the startup test starts the logger.

use std::fs;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use glance_core::diag::{self, Config, Level};
use glance_core::health::{
    HealthRegistry, MAX_REASON_CHARS, SubsystemHealthEntry, SubsystemKind, SubsystemStatus,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Simulates a startup sequence in which `failing` refuses to install (`None`)
/// while every other subsystem installs. Returns the registry and the values
/// the installer handed back, in `SubsystemKind::ALL` order.
fn simulate_startup(failing: Option<SubsystemKind>) -> (HealthRegistry, Vec<Option<()>>) {
    let mut registry = HealthRegistry::new();
    let mut installed = Vec::new();
    for kind in SubsystemKind::ALL {
        let value = if Some(kind) == failing {
            None
        } else {
            Some(())
        };
        installed.push(registry.install_option(kind, value, "injected_install_failure"));
    }
    (registry, installed)
}

fn entry(report: &[SubsystemHealthEntry], kind: SubsystemKind) -> &SubsystemHealthEntry {
    report
        .iter()
        .find(|entry| entry.subsystem() == kind)
        .unwrap_or_else(|| panic!("no health entry for {kind:?}"))
}

// REG-T119-1: see docs/regressions.md
#[test]
fn startup_logs_one_subsystem_health_line_per_subsystem_and_a_failure_does_not_stop_the_rest() {
    let _guard = lock();
    let dir = std::env::temp_dir().join(format!("glance-core-health-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    let path = dir.join("Glance.log");
    assert!(diag::start(Config::new(&path)));

    let (registry, installed) = simulate_startup(Some(SubsystemKind::Tray));
    let report = registry.report();

    // Injected failure: recorded Failed, everything else still installed Healthy.
    assert_eq!(report.entries().len(), SubsystemKind::ALL.len());
    assert_eq!(report.failed_count(), 1);
    assert!(!report.all_healthy());
    for (kind, value) in SubsystemKind::ALL.iter().zip(&installed) {
        if *kind == SubsystemKind::Tray {
            assert!(value.is_none(), "the failing subsystem installs nothing");
            assert_eq!(
                entry(report.entries(), *kind).status(),
                &SubsystemStatus::Failed {
                    reason: "injected_install_failure".to_owned(),
                }
            );
        } else {
            assert!(value.is_some(), "{kind:?} must still install");
            assert_eq!(
                entry(report.entries(), *kind).status(),
                &SubsystemStatus::Healthy,
                "{kind:?} must report Healthy"
            );
        }
    }

    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(&path).expect("read log");
    let health_lines: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(" code=subsystem.health "))
        .collect();
    assert_eq!(
        health_lines.len(),
        SubsystemKind::ALL.len(),
        "one health line per subsystem:\n{log}"
    );
    for kind in SubsystemKind::ALL {
        let matching: Vec<&&str> = health_lines
            .iter()
            .filter(|line| line.contains(&format!(" subsystem={}", kind.name())))
            .collect();
        assert_eq!(matching.len(), 1, "exactly one line for {kind:?}:\n{log}");
        let line = matching[0];
        if kind == SubsystemKind::Tray {
            assert!(line.contains(" lvl=error "), "failed line is error: {line}");
            assert!(line.contains(" status=failed "), "{line}");
            assert!(line.contains(" reason=injected_install_failure"), "{line}");
        } else {
            assert!(line.contains(" lvl=info "), "healthy line is info: {line}");
            assert!(line.contains(" status=healthy "), "{line}");
        }
    }

    // Exactly one event per subsystem startup: a later record updates the stored
    // entry without emitting a second line.
    let mut registry = registry;
    assert!(!registry.record(SubsystemKind::Tray, SubsystemStatus::Healthy));
    assert_eq!(
        entry(registry.entries(), SubsystemKind::Tray).status(),
        &SubsystemStatus::Healthy
    );
    assert!(diag::flush(Duration::from_secs(2)));
    let log = fs::read_to_string(&path).expect("read log");
    let tray_lines = log
        .lines()
        .filter(|line| {
            line.contains(" code=subsystem.health ") && line.contains(" subsystem=tray ")
        })
        .count();
    assert_eq!(tray_lines, 1, "no second tray health line:\n{log}");

    fs::remove_dir_all(&dir).ok();
}

// REG-T119-1: see docs/regressions.md
#[test]
fn a_failed_install_is_recorded_failed_while_later_subsystems_still_install() {
    let _guard = lock();
    let (registry, installed) = simulate_startup(Some(SubsystemKind::EdgeMonitor));
    assert_eq!(registry.failed_count(), 1);
    assert_eq!(
        registry.get(SubsystemKind::EdgeMonitor).map(|e| e.status()),
        Some(&SubsystemStatus::Failed {
            reason: "injected_install_failure".to_owned(),
        })
    );
    // Subsystems after the failure in startup order still installed.
    let edge_at = SubsystemKind::ALL
        .iter()
        .position(|kind| *kind == SubsystemKind::EdgeMonitor)
        .expect("edge monitor is a known subsystem");
    for value in &installed[edge_at + 1..] {
        assert!(value.is_some(), "later subsystems still install");
    }
    assert!(installed[..edge_at].iter().all(Option::is_some));
}

#[test]
fn status_levels_labels_and_reasons_match_the_report_contract() {
    let _guard = lock();
    assert_eq!(SubsystemStatus::Healthy.level(), Level::Info);
    assert_eq!(SubsystemStatus::Healthy.label(), "healthy");
    assert_eq!(SubsystemStatus::Healthy.reason(), None);

    let degraded = SubsystemStatus::Degraded {
        reason: "recovered_from_corrupt_shelf".to_owned(),
    };
    assert_eq!(degraded.level(), Level::Warn);
    assert_eq!(degraded.label(), "degraded");
    assert_eq!(degraded.reason(), Some("recovered_from_corrupt_shelf"));

    let failed = SubsystemStatus::Failed {
        reason: "install_returned_none".to_owned(),
    };
    assert_eq!(failed.level(), Level::Error);
    assert_eq!(failed.label(), "failed");
    assert_eq!(failed.reason(), Some("install_returned_none"));

    let disabled = SubsystemStatus::Disabled {
        reason: "lazy_until_first_use".to_owned(),
    };
    assert_eq!(disabled.level(), Level::Info);
    assert_eq!(disabled.label(), "disabled");
    assert_eq!(disabled.reason(), Some("lazy_until_first_use"));
}

#[test]
fn report_counts_each_status_and_all_healthy_needs_every_entry_healthy() {
    let _guard = lock();
    let mut registry = HealthRegistry::new();
    registry.record(SubsystemKind::Overlay, SubsystemStatus::Healthy);
    registry.record(
        SubsystemKind::Shelf,
        SubsystemStatus::Degraded {
            reason: "recovered_from_corrupt_shelf".to_owned(),
        },
    );
    registry.record(
        SubsystemKind::Tray,
        SubsystemStatus::Failed {
            reason: "install_returned_none".to_owned(),
        },
    );
    registry.record(
        SubsystemKind::Calendar,
        SubsystemStatus::Disabled {
            reason: "lazy_until_first_use".to_owned(),
        },
    );
    let report = registry.report();
    assert_eq!(report.healthy_count(), 1);
    assert_eq!(report.degraded_count(), 1);
    assert_eq!(report.failed_count(), 1);
    assert_eq!(report.disabled_count(), 1);
    assert!(!report.all_healthy());

    let mut clean = HealthRegistry::new();
    clean.record(SubsystemKind::Overlay, SubsystemStatus::Healthy);
    clean.record(SubsystemKind::Tray, SubsystemStatus::Healthy);
    assert!(clean.report().all_healthy());

    // Vacuous truth: nothing recorded has failed. Startup completeness is the
    // caller's check (`entries().len()`), not this predicate's.
    assert!(HealthRegistry::new().report().all_healthy());
}

#[test]
fn every_subsystem_kind_has_a_stable_unique_name_in_startup_order() {
    let _guard = lock();
    let names: Vec<&'static str> = SubsystemKind::ALL.iter().map(|kind| kind.name()).collect();
    assert_eq!(
        names,
        [
            "overlay",
            "tray",
            "edge_monitor",
            "display_observer",
            "fullscreen_monitor",
            "power_observer",
            "media",
            "calendar",
            "shelf",
            "hotkey",
            "battery",
        ]
    );
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len(), "subsystem names are unique");
}

#[test]
fn a_duplicate_record_updates_the_entry_in_place() {
    let _guard = lock();
    let mut registry = HealthRegistry::new();
    assert!(registry.record(
        SubsystemKind::Calendar,
        SubsystemStatus::Disabled {
            reason: "lazy_until_first_use".to_owned(),
        }
    ));
    assert!(!registry.record(SubsystemKind::Calendar, SubsystemStatus::Healthy));
    assert_eq!(registry.entries().len(), 1);
    assert_eq!(
        registry.get(SubsystemKind::Calendar).map(|e| e.status()),
        Some(&SubsystemStatus::Healthy)
    );
}

#[test]
fn reasons_are_bounded_and_single_line_in_the_stored_report() {
    let _guard = lock();
    let mut registry = HealthRegistry::new();
    let reason = format!("{}\nsecond line", "x".repeat(5000));
    registry.record(SubsystemKind::Overlay, SubsystemStatus::Failed { reason });
    let stored = registry
        .get(SubsystemKind::Overlay)
        .expect("overlay entry")
        .status()
        .reason()
        .expect("failed reason");
    assert!(stored.chars().count() <= MAX_REASON_CHARS, "{stored}");
    assert!(!stored.contains('\n'), "{stored}");
    assert!(!stored.contains('\r'), "{stored}");
}
