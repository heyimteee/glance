//! A Stage host (`GLANCE_STAGE=1`) leaves out only the stages that prove a console-only
//! mechanism; the console host runs the whole catalog.

mod support;

use glance_gate::catalog::{hidden_gate, not_applicable, not_applicable_stages};
use glance_gate::plan::{HostOs, HostProfile};
use support::host;

#[test]
fn a_console_host_runs_every_stage() {
    let console = host(HostOs::MacOs);
    assert_eq!(console.profile, HostProfile::Console);
    assert!(not_applicable_stages(&console).is_empty());
    let ids: Vec<String> = hidden_gate(&console)
        .stages
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert!(
        ids.iter()
            .any(|id| id.starts_with("scenario.reg157.negative."))
    );
}

#[test]
fn a_stage_host_leaves_out_exactly_the_reg157_negatives() {
    let console = host(HostOs::MacOs);
    let mut stage = host(HostOs::MacOs);
    stage.profile = HostProfile::Stage;
    let all: Vec<String> = hidden_gate(&console)
        .stages
        .into_iter()
        .map(|s| s.id)
        .collect();
    let kept: Vec<String> = hidden_gate(&stage)
        .stages
        .into_iter()
        .map(|s| s.id)
        .collect();
    let left_out: Vec<String> = not_applicable_stages(&stage)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(left_out.len(), 3, "{left_out:?}");
    assert!(
        left_out
            .iter()
            .all(|id| id.starts_with("scenario.reg157.negative."))
    );
    assert_eq!(kept.len() + left_out.len(), all.len());
    assert!(
        kept.iter()
            .any(|id| id == "scenario.reg157.cold-first-hover"),
        "the positive REG-157 stage still runs"
    );
    for id in &left_out {
        assert!(!kept.contains(id));
        assert!(not_applicable(&stage, id).is_some_and(|reason| !reason.is_empty()));
        assert!(not_applicable(&console, id).is_none());
    }
}
