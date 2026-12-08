//! Typed scenario judgement. The scenario tool normally prints one pretty-printed JSON
//! document; on an `--expect-fail` mismatch it prints the full summary first and a mismatch
//! object second. A Canary passes only when every named check failed and every other check
//! passed. Log text is never read.

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::journal::CheckObservation;
use crate::stage::ScenarioExpectation;
use crate::verdict::Verdict;

/// One check in the scenario's typed summary.
#[derive(Clone, Debug, Deserialize)]
pub struct ScenarioCheck {
    pub id: String,
    pub ok: bool,
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
}

/// The typed scenario output. `--expect-fail` prints a second document on mismatch; its
/// `targets`/`failed`/`missing`/`unexpected` fields describe the mismatch.
#[derive(Clone, Debug, Deserialize)]
pub struct ScenarioReport {
    pub ok: bool,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub pass: Option<u32>,
    #[serde(default)]
    pub fail: Option<u32>,
    #[serde(default)]
    pub checks: Vec<ScenarioCheck>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub targets: Option<Vec<String>>,
    #[serde(default)]
    pub failed: Option<Vec<String>>,
    #[serde(default)]
    pub missing: Option<Vec<String>>,
    #[serde(default)]
    pub unexpected: Option<Vec<String>>,
}

/// The result of judging one typed scenario document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScenarioVerdict {
    pub verdict: Verdict,
    pub checks: Vec<CheckObservation>,
}

impl ScenarioVerdict {
    fn fail(verdict: Verdict, checks: Vec<CheckObservation>) -> Self {
        Self { verdict, checks }
    }

    fn pass(checks: Vec<CheckObservation>) -> Self {
        Self {
            verdict: Verdict::pass(),
            checks,
        }
    }
}

/// Parse the typed scenario output. Normally the tool prints one pretty JSON document; on an
/// `--expect-fail` mismatch it prints the full summary first and a second mismatch object that
/// has no `checks`. The summary is the document that carries the typed checks, so it is used
/// only when the trailing mismatch agrees with it; a contradictory mismatch stays an error and
/// is never turned into a pass. Preceding `PASS`/`FAIL` check lines are ignored as text.
pub fn parse_output(output: &str) -> Result<ScenarioReport, String> {
    let parsed: Vec<ScenarioReport> = json_documents(output)
        .into_iter()
        .filter_map(|document| serde_json::from_str::<ScenarioReport>(document).ok())
        .collect();
    let Some(last) = parsed.last() else {
        return Err("no typed scenario JSON document in the output".to_owned());
    };
    if is_expect_fail_mismatch(last)
        && let Some(summary) = parsed.len().checked_sub(2).map(|index| &parsed[index])
        && !summary.checks.is_empty()
        && mismatch_matches_summary(summary, last)
    {
        return Ok(summary.clone());
    }
    Ok(last.clone())
}

/// The JSON documents in the output: each object starts at the beginning of the output or at a
/// line start, and ends where the next object starts. Splitting the ranges keeps a preceding
/// summary parseable instead of folding both documents into one slice.
fn json_documents(output: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    if output.trim_start().starts_with('{') {
        starts.push(output.len() - output.trim_start().len());
    }
    for (index, _) in output.match_indices("\n{") {
        starts.push(index + 1);
    }
    let mut documents = Vec::with_capacity(starts.len());
    for (position, start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(output.len());
        documents.push(output[*start..end].trim());
    }
    documents
}

/// The trailing document `main.swift` prints after an `--expect-fail` mismatch. It describes the
/// mismatch and never carries the scenario's typed checks.
fn is_expect_fail_mismatch(report: &ScenarioReport) -> bool {
    report.error.as_deref() == Some("expect-fail mismatch") && report.checks.is_empty()
}

/// Whether the mismatch document is exactly what the preceding summary says happened. A missing
/// target, a different failed set, or unexpected names the summary does not show is a
/// contradiction: the mismatch must not be replaced by the summary, and cannot buy a retry.
fn mismatch_matches_summary(summary: &ScenarioReport, mismatch: &ScenarioReport) -> bool {
    let (Some(targets), Some(failed), Some(missing), Some(unexpected)) = (
        mismatch.targets.as_ref(),
        mismatch.failed.as_ref(),
        mismatch.missing.as_ref(),
        mismatch.unexpected.as_ref(),
    ) else {
        return false;
    };
    if !missing.is_empty() {
        return false;
    }
    let summary_failed: BTreeSet<&str> = summary
        .checks
        .iter()
        .filter(|check| !check.ok)
        .map(|check| check.id.as_str())
        .collect();
    let targets: BTreeSet<&str> = targets.iter().map(String::as_str).collect();
    let failed: BTreeSet<&str> = failed.iter().map(String::as_str).collect();
    let unexpected: BTreeSet<&str> = unexpected.iter().map(String::as_str).collect();
    if failed != summary_failed {
        return false;
    }
    let computed_unexpected: BTreeSet<&str> =
        summary_failed.difference(&targets).copied().collect();
    if unexpected != computed_unexpected {
        return false;
    }
    targets.iter().all(|target| {
        summary
            .checks
            .iter()
            .any(|check| check.id == *target && !check.ok)
    })
}

/// Judge one typed scenario result.
pub fn judge(report: &ScenarioReport, expectation: &ScenarioExpectation) -> ScenarioVerdict {
    let checks: Vec<CheckObservation> = report
        .checks
        .iter()
        .map(|check| CheckObservation {
            id: check.id.clone(),
            ok: check.ok,
            detail: check.detail.clone(),
        })
        .collect();

    if let Some(error) = &report.error {
        let mut checks = checks;
        // The error is a failure in its own right. The retry rule reads only typed checks, so
        // record it as one: a user move must never buy a retry that hides a scenario error.
        checks.push(CheckObservation {
            id: "scenario_error".to_owned(),
            ok: false,
            detail: Some(serde_json::json!({ "error": error })),
        });
        return ScenarioVerdict::fail(
            Verdict::harness(format!("scenario reported an error: {error}")),
            checks,
        );
    }
    if report.checks.is_empty() {
        return ScenarioVerdict::fail(
            Verdict::harness("scenario produced no typed checks".to_owned()),
            checks,
        );
    }

    match expectation {
        ScenarioExpectation::Pass => {
            if report.ok && report.fail.unwrap_or(0) == 0 && report.checks.iter().all(|c| c.ok) {
                return ScenarioVerdict::pass(checks);
            }
            let failed: Vec<&str> = report
                .checks
                .iter()
                .filter(|check| !check.ok)
                .map(|check| check.id.as_str())
                .collect();
            let reason = if failed.is_empty() {
                "scenario ok=false without a failed typed check".to_owned()
            } else {
                format!("scenario checks failed: {}", failed.join(","))
            };
            let class = if failed.iter().any(|id| is_harness_check(id)) {
                Verdict::harness(reason)
            } else {
                Verdict::product(reason)
            };
            ScenarioVerdict::fail(class, checks)
        }
        ScenarioExpectation::Canary { must_fail } => {
            if must_fail.is_empty() {
                let mut checks = checks;
                checks.push(CheckObservation {
                    id: "canary_target".to_owned(),
                    ok: false,
                    detail: Some(serde_json::json!({
                        "problem": "a canary needs at least one named check"
                    })),
                });
                return ScenarioVerdict::fail(
                    Verdict::harness("a canary needs at least one named check".to_owned()),
                    checks,
                );
            }
            let mut problems: Vec<String> = Vec::new();
            // A missing or passed target is a failure in its own right. Recording it as a failed
            // check keeps it visible to the runner's user-input retry rule, which only looks at
            // typed checks: a user move must never buy a retry that hides a canary mismatch.
            let mut structural: Vec<CheckObservation> = Vec::new();
            let mut target_problem = |problem: String, check: String| {
                problems.push(problem.clone());
                structural.push(CheckObservation {
                    id: "canary_target".to_owned(),
                    ok: false,
                    detail: Some(serde_json::json!({ "check": check, "problem": problem })),
                });
            };
            for target in must_fail {
                match report.checks.iter().find(|check| &check.id == target) {
                    None => {
                        target_problem(format!("target check {target} is missing"), target.clone())
                    }
                    Some(check) if check.ok => {
                        target_problem(format!("target check {target} passed"), target.clone())
                    }
                    Some(_) => {}
                }
            }
            for check in &report.checks {
                if !check.ok && !must_fail.iter().any(|target| target == &check.id) {
                    problems.push(format!("unexpected check {} failed", check.id));
                }
            }
            if problems.is_empty() {
                ScenarioVerdict::pass(checks)
            } else {
                let mut checks = checks;
                checks.extend(structural);
                ScenarioVerdict::fail(
                    Verdict::harness(format!("canary mismatch: {}", problems.join("; "))),
                    checks,
                )
            }
        }
    }
}

/// Checks owned by the harness or the setup, not by the product. A failure here is a harness
/// failure, not a product regression.
fn is_harness_check(id: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "setup_",
        "preflight",
        "declared_paths_",
        "expanded_notch_",
        "settings_below_",
        "settings_unroutable",
        "real_cursor_",
        "front_app_",
        "user_activity_",
    ];
    PREFIXES.iter().any(|prefix| id.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::ScenarioExpectation;

    const SUMMARY: &str = r#"{
  "checks" : [
    {
      "detail" : {},
      "id" : "hover_opens_with_settings_behind_another_app",
      "ok" : false
    },
    {
      "detail" : {
        "attribution" : "user",
        "before" : [
          10,
          20
        ],
        "after" : [
          11,
          21
        ],
        "hid_idle" : 1.5,
        "real_events" : 2,
        "user_input_source" : "detector"
      },
      "id" : "real_cursor_unchanged",
      "ok" : false
    }
  ],
  "fail" : 2,
  "ok" : false,
  "pass" : 3,
  "pid" : 4321,
  "scenario" : "reg027",
  "session" : "/Users/test/Library/Caches/glance-vsession/reg027",
  "setup_direct" : []
}"#;

    const MISMATCH: &str = r#"{
  "error" : "expect-fail mismatch",
  "failed" : [
    "hover_opens_with_settings_behind_another_app",
    "real_cursor_unchanged"
  ],
  "missing" : [],
  "ok" : false,
  "session" : "/Users/test/Library/Caches/glance-vsession/reg027",
  "targets" : [
    "hover_opens_with_settings_behind_another_app"
  ],
  "unexpected" : [
    "real_cursor_unchanged"
  ]
}"#;

    #[test]
    fn a_plain_summary_still_parses() {
        let report = parse_output(SUMMARY).expect("summary");
        assert_eq!(report.scenario.as_deref(), Some("reg027"));
        assert_eq!(report.checks.len(), 2);
        assert!(report.error.is_none());
    }

    #[test]
    fn a_trailing_expect_fail_mismatch_keeps_the_summary_checks() {
        let report = parse_output(&format!("{SUMMARY}\n{MISMATCH}")).expect("summary wins");
        assert_eq!(report.scenario.as_deref(), Some("reg027"));
        assert_eq!(
            report.checks.len(),
            2,
            "the typed checks must survive the mismatch document"
        );
        assert!(report.error.is_none());
    }

    #[test]
    fn a_lone_expect_fail_mismatch_is_a_scenario_error() {
        let report = parse_output(MISMATCH).expect("mismatch");
        assert_eq!(report.error.as_deref(), Some("expect-fail mismatch"));
        assert!(report.checks.is_empty());
    }

    #[test]
    fn a_mismatch_that_reports_a_missing_target_is_not_replaced_by_the_summary() {
        // `missing` non-empty means a canary target passed, contradicting the summary. It must
        // stay an error rather than become a summary the retry rule could excuse.
        let contradictory = MISMATCH.replace(
            r#""missing" : []"#,
            r#""missing" : [
    "hover_opens_with_settings_behind_another_app"
  ]"#,
        );
        let report = parse_output(&format!("{SUMMARY}\n{contradictory}")).expect("mismatch");
        assert_eq!(report.error.as_deref(), Some("expect-fail mismatch"));
        assert!(report.checks.is_empty());
    }

    #[test]
    fn a_mismatch_whose_unexpected_differs_from_the_summary_is_not_trusted() {
        let contradictory = MISMATCH.replace(
            r#""unexpected" : [
    "real_cursor_unchanged"
  ]"#,
            r#""unexpected" : [
    "some_other_check"
  ]"#,
        );
        let report = parse_output(&format!("{SUMMARY}\n{contradictory}")).expect("mismatch");
        assert_eq!(report.error.as_deref(), Some("expect-fail mismatch"));
        assert!(report.checks.is_empty());
    }

    #[test]
    fn a_real_scenario_error_after_a_summary_is_still_an_error() {
        let error = r#"{
  "error" : "unknown scenario: nope",
  "ok" : false
}"#;
        let report = parse_output(&format!("{SUMMARY}\n{error}")).expect("error");
        assert_eq!(report.error.as_deref(), Some("unknown scenario: nope"));
    }

    #[test]
    fn the_summary_is_judged_with_its_expected_and_unexpected_failures() {
        let report = parse_output(&format!("{SUMMARY}\n{MISMATCH}")).expect("summary");
        let verdict = judge(
            &report,
            &ScenarioExpectation::Canary {
                must_fail: vec!["hover_opens_with_settings_behind_another_app".to_owned()],
            },
        );
        assert!(
            !verdict.verdict.is_pass(),
            "an unexpected user safety failure still needs the runner's retry rule"
        );
        assert!(
            verdict
                .checks
                .iter()
                .any(|check| check.id == "real_cursor_unchanged" && !check.ok),
            "{:?}",
            verdict.checks
        );
    }
}
