//! Blocker 5: PASSED is a positive list, never the absence of failures. Every certification stage
//! must have run and passed in this run, the new record must verify, and the final log must carry
//! the release-passed line. Warnings the old bundle continued after do not skip the record or the
//! final; the comparison is named as not judged.

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use glance_gate::away::{AwayFacts, AwayRun, run_away};
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, Request, StageTable, plan};
use glance_gate::stage::{Phase, Tier};
use glance_gate::verdict::{EXIT_HARNESS, EXIT_PRODUCT, StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, FakeUserGlance, RecordingJournal, ScriptedGuard, VirtualClock,
    stage,
};

const RELEASE_LINE: &str = "RELEASE GATE PASSED: All Glance v1.3.5 Apple M4 ceilings verified; focus/cursor/key contract unchanged.";

fn temp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-certification-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp");
    dir
}

struct World {
    root: PathBuf,
    out: PathBuf,
    dir: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = temp();
        let root = dir.join("root");
        let out = dir.join("out");
        std::fs::create_dir_all(root.join("scripts")).expect("scripts");
        std::fs::create_dir_all(root.join("tools/vsession/calibration")).expect("calibration");
        std::fs::create_dir_all(&out).expect("out");
        write_script(&root.join("scripts/check-release.sh"), "exit 0");
        std::fs::write(root.join("tools/vsession/calibration/record.json"), "{}\n")
            .expect("record");
        std::fs::write(out.join("final.log"), format!("{RELEASE_LINE}\n")).expect("final log");
        Self { root, out, dir }
    }

    fn check_release_rc(&self, rc: i32) {
        write_script(
            &self.root.join("scripts/check-release.sh"),
            &format!("exit {rc}"),
        );
    }

    fn old_record(&self) {
        // `touch -d @...` is GNU-only; BSD/macOS touch rejects it. Set the mtime directly.
        let path = self.root.join("tools/vsession/calibration/record.json");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("record");
        file.set_times(
            std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
        )
        .expect("set record mtime");
    }

    fn no_final_line(&self) {
        std::fs::write(self.out.join("final.log"), "no pass here\n").expect("final log");
    }

    fn plan(&self, stages: Vec<glance_gate::stage::Stage>) -> Plan {
        plan(
            &StageTable {
                preflight: Vec::new(),
                stages,
                deferred: Vec::new(),
            },
            &Request {
                mode: Mode::Away,
                approval: Some(
                    AwayApproval::new_at("the user said away", 1_766_000_000_000)
                        .expect("approval"),
                ),
                run_id: "certification".to_owned(),
            },
            &support::host_with(self.root.clone(), self.root.join("home"), HostOs::MacOs),
        )
        .expect("plan")
    }

    fn run(
        &self,
        plan: &Plan,
        executions: Vec<FakeExecution>,
        user: &mut FakeUserGlance,
    ) -> glance_gate::away::AwayReport {
        let mut executor = FakeExecutor::default();
        for execution in executions {
            executor = executor.with_execution(execution);
        }
        run_away(
            AwayRun {
                plan,
                approval: plan.approval.as_ref().expect("approval"),
                facts: AwayFacts {
                    app_commit: "abc123".to_owned(),
                    app_code_sha256: "fixed-sha".to_owned(),
                    app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
                    settings_open_mb: "28.0".to_owned(),
                    settings_closed_mb: "24.4".to_owned(),
                },
                out_dir: self.out.clone(),
                estimate_ms: 0,
                now_ms: 1_766_000_000_000,
                diagnostic: false,
                watch: None,
            },
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut RecordingJournal::default(),
            user,
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.dir));
    }
}

fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("script");
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("chmod");
}

fn cert_stage(id: &str, order: u32) -> glance_gate::stage::Stage {
    let mut stage = stage(id, Tier::Visible, Phase::Normal, 5, 100);
    stage.certification = true;
    stage.order = Some(order);
    stage
}

fn warn_stage(id: &str, code: i32) -> glance_gate::stage::Stage {
    let mut stage = stage(id, Tier::Visible, Phase::Normal, 5, 100);
    stage.warn_only = true;
    stage.allowed_exit_codes = vec![75];
    stage.order = Some(1);
    if code == 75 {
        stage.name = "compare".to_owned();
    }
    stage
}

fn passing(n: usize) -> Vec<FakeExecution> {
    (0..n).map(|_| FakeExecution::pass("")).collect()
}

#[test]
fn a_peer_warning_does_not_skip_the_record_or_the_final() {
    let world = World::new();
    let plan = world.plan(vec![
        warn_stage("peer", 3),
        cert_stage("away.evidence", 2),
        cert_stage("away.record.calibration", 3),
        cert_stage("away.final", 4),
    ]);
    let mut executions = vec![FakeExecution::fail(3)];
    executions.extend(passing(3));
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, executions, &mut user);
    assert_eq!(report.report.exit_code, 0, "{:#?}", report.report.verdict);
    assert!(report.certified, "{:?}", report.certification_problems);
    assert!(
        report
            .report
            .stages
            .iter()
            .any(|stage| stage.stage_id == "away.final"
                && matches!(stage.status, StageOutcome::Pass)),
        "the final ran: {:#?}",
        report.report.stages
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("peer")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn a_comparison_warning_is_named_not_judged_and_still_runs_the_final() {
    let world = World::new();
    let plan = world.plan(vec![
        warn_stage("away.settings.compare", 75),
        cert_stage("away.evidence", 2),
        cert_stage("away.record.calibration", 3),
        cert_stage("away.final", 4),
    ]);
    let mut executions = vec![FakeExecution::fail(75)];
    executions.extend(passing(3));
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, executions, &mut user);
    assert_eq!(report.report.exit_code, 0, "{:#?}", report.report.verdict);
    assert!(report.certified);
    assert!(
        report
            .not_judged
            .iter()
            .any(|entry| entry.contains("away.settings.compare")),
        "{:?}",
        report.not_judged
    );
    assert!(
        report
            .report
            .stages
            .iter()
            .any(|stage| stage.stage_id == "away.final"),
        "the final ran"
    );
}

#[test]
fn a_skipped_certification_stage_is_not_certified() {
    let world = World::new();
    let mut skipped = cert_stage("away.final", 4);
    skipped.optional = true;
    let plan = world.plan(vec![skipped]);
    let mut executor = FakeExecutor {
        start_failure: Some(glance_gate::executor::ExecutorError::missing_program(
            "fixture missing",
        )),
        ..FakeExecutor::default()
    };
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: plan.approval.as_ref().expect("approval"),
            facts: AwayFacts::default(),
            out_dir: world.out.clone(),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        &mut FakeUserGlance::not_running(),
    );
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(
        report
            .certification_problems
            .iter()
            .any(|problem| problem.contains("away.final")),
        "{:?}",
        report.certification_problems
    );
}

#[test]
fn a_warned_certification_stage_is_not_certified() {
    let world = World::new();
    let mut warned = cert_stage("away.final", 4);
    warned.warn_only = true;
    let plan = world.plan(vec![warned]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, vec![FakeExecution::fail(1)], &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
}

#[test]
fn a_stale_record_is_not_certified() {
    let world = World::new();
    world.old_record();
    let plan = world.plan(vec![cert_stage("away.final", 4)]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, passing(1), &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(
        report
            .certification_problems
            .iter()
            .any(|problem| problem.contains("predates")),
        "{:?}",
        report.certification_problems
    );
}

#[test]
fn a_record_check_release_refusal_is_not_certified() {
    let world = World::new();
    world.check_release_rc(65);
    let plan = world.plan(vec![cert_stage("away.final", 4)]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, passing(1), &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(
        report
            .certification_problems
            .iter()
            .any(|problem| problem.contains("check-release.sh")),
        "{:?}",
        report.certification_problems
    );
}

#[test]
fn a_missing_final_release_line_is_not_certified() {
    let world = World::new();
    world.no_final_line();
    let plan = world.plan(vec![cert_stage("away.final", 4)]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, passing(1), &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(
        report
            .certification_problems
            .iter()
            .any(|problem| problem.contains("release-passed")),
        "{:?}",
        report.certification_problems
    );
}

#[test]
fn a_failed_certification_stage_stays_a_product_failure() {
    let world = World::new();
    let plan = world.plan(vec![cert_stage("away.final", 4)]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, vec![FakeExecution::fail(1)], &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, EXIT_PRODUCT);
    assert!(matches!(
        report.report.verdict,
        Verdict::Fail { .. } | Verdict::Environment { .. }
    ));
}

#[test]
fn a_plan_without_certification_stages_is_not_a_certification() {
    let world = World::new();
    let plan = world.plan(vec![stage("one", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut user = FakeUserGlance::not_running();
    let report = world.run(&plan, passing(1), &mut user);
    assert!(!report.certified);
    assert_eq!(report.report.exit_code, 0);
}
