//! Every abort the old away bundle or wrapper made has a typed check that still stops the run.
//! The old wording is on the left; the new stage/check id is asserted on the right.

mod support;

use std::collections::BTreeMap;

use glance_gate::checks;
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, Request, StageTable, plan};
use glance_gate::preflight::{PreflightFailure, PreflightSpec};
use glance_gate::run::run;
use glance_gate::stage::{ArtifactCheck, Tier};
use glance_gate::verdict::{StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, VirtualClock, host, stage,
};

fn away_plan(stages: Vec<glance_gate::stage::Stage>) -> Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(AwayApproval::new_at("away", 1_766_000_000_000).expect("approval")),
            run_id: "aborts".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("away plan")
}

fn check_stage(id: &str, check: ArtifactCheck) -> glance_gate::stage::Stage {
    let mut stage = stage(id, Tier::Visible, glance_gate::stage::Phase::Normal, 5, 100);
    stage.action = glance_gate::stage::Action::Check { check };
    stage
}

fn documents(path: &str, text: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(path.to_owned(), text.to_owned())])
}

fn failed(findings: &[glance_gate::stage::CheckFinding], id: &str) -> bool {
    findings
        .iter()
        .any(|finding| finding.id == id && !finding.ok)
}

type AbortCase = (
    &'static str,
    &'static str,
    ArtifactCheck,
    BTreeMap<String, String>,
    &'static str,
);

#[test]
fn the_old_document_aborts_have_a_typed_check_that_fails() {
    let cases: Vec<AbortCase> = vec![
        (
            "front app not restored",
            "away.front.check",
            ArtifactCheck::FrontRestored {
                start: "start.json".to_owned(),
                end: "end.json".to_owned(),
            },
            BTreeMap::from([
                (
                    "start.json".to_owned(),
                    "{\"front_pid\":1,\"front_bundle\":\"com.test.one\"}".to_owned(),
                ),
                (
                    "end.json".to_owned(),
                    "{\"front_pid\":2,\"front_bundle\":\"com.test.two\"}".to_owned(),
                ),
            ]),
            "front_app_unchanged",
        ),
        (
            "REAL_SUMMARY missing",
            "away.real.check",
            ArtifactCheck::RealCursorReport {
                path: "real.txt".to_owned(),
            },
            documents("real.txt", "no summary"),
            "real_cursor_report",
        ),
        (
            "cursor not restored",
            "away.real.check",
            ArtifactCheck::RealCursorReport {
                path: "real.txt".to_owned(),
            },
            documents(
                "real.txt",
                "REAL_SUMMARY runs=10 popup=10 row2=10\nREAL restored cursor=1.0,2.0 cursor_now=9.0,9.0 user_windows_unchanged=true user_ok=true\nfront=x\n",
            ),
            "real_cursor_unchanged",
        ),
        (
            "user windows changed",
            "away.real.check",
            ArtifactCheck::RealCursorReport {
                path: "real.txt".to_owned(),
            },
            documents(
                "real.txt",
                "REAL_SUMMARY runs=10 popup=10 row2=10\nREAL restored cursor=1.0,2.0 cursor_now=1.0,2.0 user_windows_unchanged=false user_ok=false\nfront=x\n",
            ),
            "user_windows_unchanged",
        ),
        (
            "comparison says hidden memory is certified",
            "away.settings.compare.check",
            ArtifactCheck::SettingsCompareDeferred {
                path: "compare.json".to_owned(),
            },
            documents(
                "compare.json",
                "{\"memory\":{\"tier\":\"certified\",\"certified\":true}}",
            ),
            "settings_compare_memory_deferred",
        ),
        (
            "unknown Settings failure",
            "away.settings.check",
            ArtifactCheck::SettingsVerdict {
                log: "settings.log".to_owned(),
                relative_timing: false,
            },
            documents("settings.log", "GATE done\nGATE fail=latency tab=slow\n"),
            "settings_unknown_latency_tab_slow",
        ),
    ];
    for (old, new_id, check, docs, finding) in cases {
        let findings = checks::evaluate(&check, &docs);
        assert!(failed(&findings, finding), "{old}: {findings:?}");
        let plan = away_plan(vec![check_stage(new_id, check)]);
        let mut executor = FakeExecutor {
            check_findings: findings,
            ..FakeExecutor::default()
        };
        let report = run(
            &plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut RecordingJournal::default(),
        );
        assert!(
            matches!(report.stages[0].status, StageOutcome::Fail { .. }),
            "{old} did not stop the run: {:?}",
            report.stages[0].status
        );
    }
}

#[test]
fn the_old_preflight_aborts_still_stop_before_any_stage() {
    let cases = [
        (
            "production bundle id",
            PreflightSpec::BundleIdNot {
                app: "/tmp/Glance.app".to_owned(),
                forbidden: "com.heyimteee.glance".to_owned(),
            },
        ),
        (
            "production path",
            PreflightSpec::PathPrefixRefused {
                path: "/Applications/Glance.app".to_owned(),
                prefix: "/Applications/".to_owned(),
            },
        ),
        (
            "existing virtual session",
            PreflightSpec::CurrentSessionAbsent {
                marker: "/tmp/current".to_owned(),
            },
        ),
    ];
    for (old, spec) in cases {
        let check = glance_gate::preflight::PreflightCheck {
            id: "abort".to_owned(),
            description: old.to_owned(),
            failure: PreflightFailure::Environment,
            spec,
        };
        let plan = plan(
            &StageTable {
                preflight: vec![check],
                stages: vec![stage(
                    "visible",
                    Tier::Visible,
                    glance_gate::stage::Phase::Normal,
                    5,
                    100,
                )],
                deferred: Vec::new(),
            },
            &Request {
                mode: Mode::Away,
                approval: Some(AwayApproval::new_at("away", 1_766_000_000_000).expect("approval")),
                run_id: "aborts".to_owned(),
            },
            &host(HostOs::MacOs),
        )
        .expect("plan");
        let mut executor = FakeExecutor::default().with_preflight(
            "abort",
            glance_gate::preflight::PreflightResult::failed(old),
        );
        let report = run(
            &plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut RecordingJournal::default(),
        );
        assert!(
            report.verdict.is_environment(),
            "{old}: {:?}",
            report.verdict
        );
        assert!(report.stages.is_empty(), "{old} started a stage");
    }
}

#[test]
fn the_old_guard_and_command_aborts_stop_the_run() {
    let plan = away_plan(vec![stage(
        "visible",
        Tier::Visible,
        glance_gate::stage::Phase::Normal,
        5,
        100,
    )]);
    let mut input = support::healthy();
    input.real_input_since_last = true;
    let mut executor = FakeExecutor::default();
    let report = run(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![input]),
        &mut RecordingJournal::default(),
    );
    assert!(
        report.verdict.is_environment(),
        "user input: {:?}",
        report.verdict
    );
    assert_eq!(executor.start_priority.len(), 0);

    let mut compare = stage(
        "away.settings.compare",
        Tier::Visible,
        glance_gate::stage::Phase::Normal,
        5,
        100,
    );
    compare.allowed_exit_codes = vec![75];
    let plan = away_plan(vec![compare]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let report = run(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(
        matches!(report.verdict, Verdict::Fail { .. }),
        "compare exit 1: {:?}",
        report.verdict
    );
}
