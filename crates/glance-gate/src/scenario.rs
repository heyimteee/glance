//! Typed scenario judgement. The scenario tool prints one pretty-printed JSON document; a
//! Canary passes only when every named check failed and every other check passed. Log text is
//! never read.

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

/// Parse the last JSON object in the captured output. The scenario tool prints a pretty JSON
/// document at a line start; preceding `PASS`/`FAIL` check lines are ignored as text.
pub fn parse_output(output: &str) -> Result<ScenarioReport, String> {
    let mut starts: Vec<usize> = Vec::new();
    if output.trim_start().starts_with('{') {
        starts.push(output.len() - output.trim_start().len());
    }
    for (index, _) in output.match_indices("\n{") {
        starts.push(index + 1);
    }
    for start in starts.into_iter().rev() {
        let candidate = output[start..].trim();
        if let Ok(report) = serde_json::from_str::<ScenarioReport>(candidate) {
            return Ok(report);
        }
    }
    Err("no typed scenario JSON document in the output".to_owned())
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
