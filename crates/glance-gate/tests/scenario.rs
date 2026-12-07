use glance_gate::scenario::{judge, parse_output};
use glance_gate::stage::ScenarioExpectation;
use glance_gate::verdict::Verdict;

fn document(checks: &[(&str, bool)], ok: bool) -> String {
    let checks: Vec<serde_json::Value> = checks
        .iter()
        .map(|(id, passed)| serde_json::json!({"id": id, "ok": passed, "detail": {}}))
        .collect();
    format!(
        "PASS setup_hover_expands {{}}\n{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "ok": ok,
            "scenario": "fixture",
            "pass": checks.iter().filter(|check| check["ok"] == true).count(),
            "fail": checks.iter().filter(|check| check["ok"] == false).count(),
            "checks": checks,
        }))
        .expect("json")
    )
}

#[test]
fn the_parser_reads_the_last_typed_document_after_log_lines() {
    let report = parse_output(&document(&[("hover_expands", true)], true)).expect("parse");
    assert!(report.ok);
    assert_eq!(report.checks.len(), 1);
    assert_eq!(report.checks[0].id, "hover_expands");
}

#[test]
fn a_fixed_scenario_passes_only_when_every_typed_check_passes() {
    let report = parse_output(&document(&[("hover_expands", true)], true)).expect("parse");
    let verdict = judge(&report, &ScenarioExpectation::Pass);
    assert_eq!(verdict.verdict, Verdict::pass());
}

#[test]
fn a_canary_with_no_named_target_is_a_harness_failure() {
    let report = parse_output(&document(&[("hover_expands", true)], true)).expect("parse");
    let verdict = judge(
        &report,
        &ScenarioExpectation::Canary {
            must_fail: Vec::new(),
        },
    );
    assert_eq!(verdict.verdict.class_name(), "harness");
}
