//! Evidence tool: the pure selection time, separate from git and cargo metadata.
//!
//!   cargo test -p glance-gate --test selection_time -- --ignored --nocapture

mod support;

use std::path::PathBuf;
use std::time::Instant;

use glance_gate::affected::{Workspace, select};
use glance_gate::catalog::hidden_gate;
use glance_gate::quick::{QuickRequest, plan_for};
use support::host;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
#[ignore = "evidence tool; run with --ignored --nocapture"]
fn one_thousand_selections() {
    let workspace = Workspace::for_repo(&root()).expect("workspace metadata");
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = hidden_gate(&host);
    let paths = vec![
        "crates/glance-macos/src/settings_window.rs".to_owned(),
        "crates/glance-ui/src/notch_shell.rs".to_owned(),
        "docs/regressions.md".to_owned(),
    ];
    // Warm the code paths once.
    let _ = select(&table, &workspace, &paths);
    let started = Instant::now();
    for _ in 0..1_000 {
        let selection = select(&table, &workspace, &paths);
        std::hint::black_box(selection.stages.len());
    }
    let elapsed = started.elapsed();
    println!(
        "1000 selections: {:.3} ms total, {:.3} us each",
        elapsed.as_secs_f64() * 1_000.0,
        elapsed.as_secs_f64() * 1_000_000.0 / 1_000.0
    );
}

#[test]
#[ignore = "evidence tool; run with --ignored --nocapture"]
fn quick_selection_for_three_settings_and_three_notch_edits() {
    let workspace = Workspace::for_repo(&root()).expect("workspace metadata");
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = hidden_gate(&host);
    let request = QuickRequest::new(root(), "HEAD");
    println!(
        "{:<58} {:>7} {:>7} {:>9} {:>11} {:>13}  stages",
        "edit", "affected", "serial_s", "sum/4_s", "bound_s", "max_stage_s"
    );
    for path in [
        "crates/glance-macos/src/settings_window.rs",
        "crates/glance-macos/src/settings_window/geometry.rs",
        "crates/glance-macos/src/settings_window/views.rs",
        "crates/glance-ui/src/notch_shell.rs",
        "crates/glance-macos/src/window.rs",
        "crates/glance-macos/src/hover.rs",
    ] {
        let quick =
            plan_for(&request, &workspace, &table, &host, &[path.to_owned()]).expect("quick plan");
        let hidden = quick.hidden.as_ref().expect("affected stages");
        let serial: u64 = hidden
            .stages
            .iter()
            .map(|planned| planned.stage.cost_ms)
            .sum();
        let max = hidden
            .stages
            .iter()
            .map(|planned| planned.stage.cost_ms)
            .max()
            .unwrap_or(0);
        let four_lane = serial.div_ceil(4);
        let bound = four_lane.max(max);
        println!(
            "{:<58} {:>7} {:>7.1} {:>9.1} {:>11.1} {:>13.1}  {}",
            path,
            quick.affected,
            serial as f64 / 1000.0,
            four_lane as f64 / 1000.0,
            bound as f64 / 1000.0,
            max as f64 / 1000.0,
            hidden
                .stages
                .iter()
                .map(|planned| planned.stage.id.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
}
