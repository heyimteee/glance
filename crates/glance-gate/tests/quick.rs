//! `glance-gate quick`: the three steps, the final table and the quick-build refusal.

mod support;

use std::path::PathBuf;
use std::process::Command;

use glance_gate::affected::{Workspace, select};
use glance_gate::catalog::hidden_gate;
use glance_gate::clock::Clock;
use glance_gate::executor::ExitStatus;
use glance_gate::guard::Guard;
use glance_gate::journal::Journal;
use glance_gate::plan::{AwayApproval, Host, Mode, Request, StageTable, plan};
use glance_gate::preflight::PreflightSpec;
use glance_gate::quick::{
    BUILD_MARKER, BUILD_MARKER_VALUE, BuildKind, NotRunReason, QuickObserver, QuickOutcome,
    QuickRequest, QuickStep, SilentObserver, build_kind, plan_for, quick_app_dir,
    quick_build_refusal, release_only, run,
};
use glance_gate::stage::{
    Action, CommandSpec, Exclusivity, Input, Phase, Resources, ScenarioExpectation, Stage,
    StageGroup, Storable, Tier,
};
use glance_gate::stored::{Lookup, StageKey, StoreError, StoredPass, StoredVerdicts};
use glance_gate::verdict::{FailureClass, StageOutcome, Verdict};
use support::{
    FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, VirtualClock, command, host,
    write_scenario_output,
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn request() -> QuickRequest {
    QuickRequest::new(root(), "HEAD")
}

fn run_quick(
    quick: &glance_gate::quick::QuickPlan,
    executor: &mut FakeExecutor,
    clock: &mut VirtualClock,
    guard: &mut ScriptedGuard,
    journal: &mut RecordingJournal,
) -> glance_gate::quick::QuickReport {
    let mut observer = SilentObserver;
    run(quick, executor, clock, guard, journal, &mut observer, None)
}

fn real_workspace() -> Workspace {
    Workspace::for_repo(&root()).expect("workspace metadata")
}

fn real_table(host: &Host) -> StageTable {
    hidden_gate(host)
}

/// One passing execution for each command step (logic, checks, build), then the hidden stages.
fn executor_for(quick: &glance_gate::quick::QuickPlan, hidden: &[FakeExecution]) -> FakeExecutor {
    let mut executor = FakeExecutor::default();
    for _ in 0..(2 + quick.checks.len()) {
        executor = executor.with_execution(FakeExecution::pass(""));
    }
    for execution in hidden {
        executor = executor.with_execution(execution.clone());
    }
    executor
}

/// Passing executions for the hidden plan, typed by action.
fn hidden_executions(quick: &glance_gate::quick::QuickPlan) -> Vec<FakeExecution> {
    let output = write_scenario_output(&[("fixture", true)], true);
    quick
        .hidden
        .as_ref()
        .map(|hidden| {
            hidden
                .stages
                .iter()
                .map(|planned| match &planned.stage.action {
                    Action::Scenario {
                        expectation: ScenarioExpectation::Canary { must_fail },
                        ..
                    } => {
                        let checks: Vec<(&str, bool)> =
                            must_fail.iter().map(|id| (id.as_str(), false)).collect();
                        FakeExecution::pass(write_scenario_output(&checks, false))
                    }
                    Action::Scenario { .. } => FakeExecution::pass(output.clone()),
                    _ => FakeExecution::pass(""),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn the_quick_plan_names_the_logic_build_selected_checks_and_everything_not_run() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-macos/src/settings_window.rs".to_owned()],
    )
    .expect("quick plan");

    assert!(quick.logic.program.ends_with("scripts/check-logic.sh"));
    assert!(
        quick
            .build
            .program
            .ends_with("scripts/bundle-macos-quick.sh")
    );
    assert_eq!(quick.app, quick_app_dir(&root()));
    let hidden = quick.hidden.as_ref().expect("a hidden plan");
    assert_eq!(hidden.stages.len(), quick.affected, "{:?}", hidden.stages);
    assert!(
        quick.affected >= 7,
        "settings_window affects more checks: {}",
        quick.affected
    );
    let ids: Vec<&str> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert!(ids.contains(&"script.settings-seam"), "{ids:?}");
    assert!(ids.contains(&"script.settings-clipping"), "{ids:?}");
    assert!(ids.contains(&"script.settings-matrix"), "{ids:?}");
    assert!(
        hidden
            .stages
            .iter()
            .all(|planned| planned.stage.tier == Tier::Hidden)
    );
    assert!(
        !quick
            .not_run
            .iter()
            .any(|entry| entry.reason == NotRunReason::OverBudget),
        "the default must not budget: {:?}",
        quick.not_run
    );

    // Every table stage is named either as run or as not run: no silent omissions.
    let listed: std::collections::BTreeSet<String> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.id.clone())
        .chain(quick.not_run.iter().map(|entry| entry.stage_id.clone()))
        .collect();
    let all: std::collections::BTreeSet<String> = table
        .stages
        .iter()
        .map(|stage| stage.id.clone())
        .chain(table.deferred.iter().map(|entry| entry.stage.id.clone()))
        .collect();
    assert_eq!(listed, all);

    assert!(
        quick
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "soak.chained-10"),
        "the soak must be named not run"
    );
    assert!(
        quick
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "release-gate.hidden-memory"),
        "deferred memory must be named not run"
    );
}

#[test]
fn docs_and_regressions_checks_run_as_steps_when_they_read_the_change() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["docs/regressions.md".to_owned()],
    )
    .expect("quick plan");
    let names: Vec<&str> = quick.checks.iter().map(|check| check.name).collect();
    assert_eq!(names, vec!["docs", "regressions"], "{:?}", quick.checks);
    assert!(quick.hidden.is_none());

    let mut executor = executor_for(&quick, &[]);
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    let steps: Vec<&str> = report.steps.iter().map(|step| step.name).collect();
    assert_eq!(steps, vec!["logic", "docs", "regressions", "build"]);
    assert!(report.outcome.is_pass(), "{:?}", report.outcome);
}

#[test]
fn a_rust_change_plans_the_regression_check_but_not_the_docs_check() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let names: Vec<&str> = quick.checks.iter().map(|check| check.name).collect();
    assert_eq!(names, vec!["regressions"], "{:?}", quick.checks);
}

#[derive(Default)]
struct RecordingObserver {
    steps: Vec<&'static str>,
    stages: Vec<String>,
}

impl QuickObserver for RecordingObserver {
    fn step_finished(&mut self, step: &QuickStep) {
        self.steps.push(step.name);
    }

    fn stage_finished(&mut self, stage_id: &str, _outcome: &StageOutcome, _duration_ms: u64) {
        self.stages.push(stage_id.to_owned());
    }
}

#[test]
fn the_observer_reports_each_hidden_stage_in_order() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = budget_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = executor_for(&quick, &hidden_executions(&quick));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let mut observer = RecordingObserver::default();
    let report = run(
        &quick,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &mut observer,
        None,
    );
    assert!(report.outcome.is_pass());
    assert_eq!(observer.steps, vec!["logic", "regressions", "build"]);
    assert_eq!(observer.stages, vec!["probe.a", "probe.b", "probe.c"]);
}

#[test]
fn a_hidden_failure_is_reported_before_the_run_returns_and_stops() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = budget_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = FakeExecutor::default();
    for _ in 0..(2 + quick.checks.len()) {
        executor = executor.with_execution(FakeExecution::pass(""));
    }
    executor = executor.with_execution(FakeExecution::fail(1));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let mut observer = RecordingObserver::default();
    let report = run(
        &quick,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &mut observer,
        None,
    );
    assert!(!report.outcome.is_pass());
    assert_eq!(observer.stages, vec!["probe.a"]);
    assert_eq!(report.hidden.expect("hidden").stages.len(), 1);
}

#[test]
fn an_unknown_change_runs_every_hidden_stage() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["some/unknown/place.xyz".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.expect("a hidden plan");
    let runnable = table
        .stages
        .iter()
        .filter(|stage| !release_only(stage) && !glance_gate::quick::soak(stage))
        .count();
    assert_eq!(hidden.stages.len(), runnable);
    assert!(hidden.deferred.is_empty());
    assert!(
        quick
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "soak.chained-10" && entry.reason == NotRunReason::Soak),
        "the soak is always named out: {:?}",
        quick.not_run
    );
}

#[test]
fn a_docs_only_change_plans_the_docs_check_and_no_hidden_step() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["README.md".to_owned()],
    )
    .expect("quick plan");
    assert!(quick.hidden.is_none());
    assert!(
        quick.checks.iter().any(|check| check.name == "docs"),
        "check-docs must be a step: {:?}",
        quick.checks
    );
    assert!(
        !quick.notes.iter().any(|note| note.contains("check-docs")),
        "a step is not also named as not run: {:?}",
        quick.notes
    );
    assert_eq!(quick.not_run.len(), table.stages.len());
}

#[test]
fn quick_stops_after_a_failed_logic_check() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    assert!(
        quick.hidden.is_some(),
        "the fixture change must select a stage"
    );

    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);

    assert_eq!(report.steps.len(), 1, "the build must not start");
    assert!(!report.steps[0].verdict.is_pass());
    assert!(!report.outcome.is_pass());
    assert!(!matches!(report.outcome, QuickOutcome::Environment(_)));
    assert!(report.hidden.is_none());
}

#[test]
fn the_default_runs_every_affected_stage_including_scripts_and_repeats() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-macos/src/settings_window/geometry.rs".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.as_ref().expect("a hidden plan");
    let ids: Vec<&str> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(hidden.stages.len(), quick.affected, "{ids:?}");
    for expected in [
        "scenario.reg076.fixed",
        "scenario.settings-size.fixed",
        "scenario.settings-scroll.fixed.1",
        "scenario.settings-scroll.fixed.2",
        "scenario.settings-scroll.fixed.3",
        "script.settings-seam",
        "script.settings-clipping",
        "script.settings-matrix",
    ] {
        assert!(ids.contains(&expected), "{expected} missing from {ids:?}");
    }
    assert!(
        !quick
            .not_run
            .iter()
            .any(|entry| entry.reason == NotRunReason::OverBudget),
        "the default must run the whole affected set: {:?}",
        quick.not_run
    );

    let executor = executor_for(&quick, &hidden_executions(&quick));
    let mut executor = executor;
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(report.outcome.is_pass(), "{:?}", report.outcome);
    let hidden = report.hidden.expect("a hidden report");
    assert_eq!(hidden.stages.len(), quick.affected);
    assert!(report.steps.iter().all(|step| step.verdict.is_pass()));
}

#[test]
fn first_runs_one_check_and_reports_its_own_outcome_never_a_pass() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let mut req = request();
    req.first = true;
    let quick = plan_for(
        &req,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-macos/src/settings_window/geometry.rs".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.as_ref().expect("a hidden plan");
    let run_ids: Vec<String> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.id.clone())
        .collect();
    let run_count = run_ids.len();
    assert!(run_count >= 1, "{run_ids:?}");
    assert!(run_count < quick.affected, "{run_count}/{}", quick.affected);
    assert!(quick.affected >= 14, "affected={}", quick.affected);
    assert!(
        quick
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "scenario.settings-size.fixed"
                && entry.reason == NotRunReason::OverBudget)
    );

    let mut executor = executor_for(&quick, &hidden_executions(&quick));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(!report.outcome.is_pass(), "{:?}", report.outcome);
    assert_eq!(report.outcome.class_name(), "first_checks_ok");
    assert_eq!(report.exit_code, 3);
    assert!(
        matches!(
            report.outcome,
            QuickOutcome::FirstChecksOk {
                run,
                affected,
                not_run
            } if run == run_count
                && affected == quick.affected
                && not_run == quick.affected - run_count
        ),
        "{:?}",
        report.outcome
    );
    assert!(
        report.outcome.summary().starts_with(&format!(
            "FIRST CHECKS OK: {run_count} of {} affected checks run, {} not run",
            quick.affected,
            quick.affected - run_count
        )),
        "{}",
        report.outcome.summary()
    );
}

#[test]
fn first_with_no_check_inside_the_budget_is_not_a_pass() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let mut table = one_stage_table(&host, "hidden.consistency");
    table.stages[0].cost_ms = 30_000;
    table.stages[0].action = Action::Command {
        command: command(support::true_program()),
    };
    let mut req = request();
    req.first = true;
    let quick = plan_for(
        &req,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    assert!(quick.hidden.is_none());
    assert_eq!(quick.affected, 1);
    let mut executor = executor_for(&quick, &[]);
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(!report.outcome.is_pass(), "{:?}", report.outcome);
    assert!(matches!(
        report.outcome,
        QuickOutcome::FirstChecksOk {
            run: 0,
            affected: 1,
            not_run: 1
        }
    ));
    assert_eq!(report.exit_code, 3);
}

#[test]
fn first_may_pass_when_it_runs_every_affected_check() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let mut req = request();
    req.first = true;
    let quick = plan_for(
        &req,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    assert_eq!(quick.affected, 1);
    let mut executor = executor_for(&quick, &hidden_executions(&quick));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(report.outcome.is_pass(), "{:?}", report.outcome);
}

#[test]
fn a_quick_marked_app_is_refused_by_a_release_only_stage() {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-quick-app-{}-{}",
        std::process::id(),
        unique()
    ));
    let resources = dir.join("Contents/Resources");
    std::fs::create_dir_all(&resources).expect("create app resources");
    std::fs::write(resources.join("GlanceBuildKind"), "quick\n").expect("write marker");
    assert_eq!(build_kind(&dir), BuildKind::Quick);

    let mut host = host(glance_gate::plan::HostOs::MacOs);
    host.app.fixed = dir.clone();
    let memory = memory_stage();
    let table = StageTable {
        preflight: Vec::new(),
        stages: vec![memory],
        deferred: Vec::new(),
    };
    let approval = AwayApproval::new("away").expect("approval");
    let plan = plan(
        &table,
        &Request {
            mode: Mode::Visible,
            approval: Some(approval),
            run_id: "quick-refusal".to_owned(),
        },
        &host,
    )
    .expect("visible plan");
    assert!(release_only(&plan.stages[0].stage));
    let refusal = quick_build_refusal(&plan).expect("refusal");
    assert!(refusal.contains("quick"), "{refusal}");

    let mut executor = FakeExecutor::default();
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = glance_gate::run::run_with(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        glance_gate::run::RunOptions::default(),
    );
    assert!(matches!(report.verdict, Verdict::Environment { .. }));
    assert!(report.stages.is_empty(), "no stage may start");
}

#[test]
fn a_quick_budget_runs_the_likeliest_affected_checks_first() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = budget_table(&host);
    let mut req = request();
    req.first = true;
    let quick = plan_for(
        &req,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.as_ref().expect("a hidden plan");
    let ran: Vec<&str> = hidden
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(ran.len(), 1, "budget must stop after the first: {ran:?}");
    assert!(
        quick
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "probe.b" && entry.reason == NotRunReason::OverBudget),
        "{:?}",
        quick.not_run
    );
}

#[test]
fn the_build_marker_is_quick_only_when_the_file_says_so() {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-build-kind-{}-{}",
        std::process::id(),
        unique()
    ));
    std::fs::create_dir_all(dir.join("Contents/Resources")).expect("create");
    assert_eq!(build_kind(&dir), BuildKind::Release);
    std::fs::write(dir.join(BUILD_MARKER), format!(" {BUILD_MARKER_VALUE}\n")).expect("write");
    assert_eq!(build_kind(&dir), BuildKind::Quick);
    assert!(BUILD_MARKER.ends_with("GlanceBuildKind"));
}

#[test]
fn a_release_only_stage_is_typed_from_tier_group_and_inputs() {
    let mut stage = memory_stage();
    assert!(release_only(&stage));
    stage.tier = Tier::Hidden;
    stage.group = StageGroup::HiddenGate;
    stage.inputs = vec![Input::Tool(glance_gate::stage::Tool::VerifyReleaseGate)];
    assert!(release_only(&stage));
    stage.inputs = vec![Input::App(glance_gate::stage::AppRole::Release)];
    assert!(release_only(&stage));
    stage.evidence_only = false;
    stage.inputs = vec![Input::App(glance_gate::stage::AppRole::Fixed)];
    assert!(!release_only(&stage));
    stage.evidence_only = true;
    assert!(
        release_only(&stage),
        "an evidence-only hidden stage is release-only"
    );
}

fn one_stage_table(host: &Host, id: &str) -> StageTable {
    let mut stage = hidden_stage(host, id, 1_000, 5);
    stage.action = Action::Scenario {
        command: command("/bin/vsession-scenario"),
        scenario: "hidden-flow".to_owned(),
        expectation: glance_gate::stage::ScenarioExpectation::Pass,
    };
    StageTable {
        preflight: Vec::new(),
        stages: vec![stage],
        deferred: Vec::new(),
    }
}

fn budget_table(host: &Host) -> StageTable {
    let mut stages = Vec::new();
    for (id, cost, likelihood) in [
        ("probe.a", 5_000, 5),
        ("probe.b", 5_000, 4),
        ("probe.c", 5_000, 3),
    ] {
        let mut stage = hidden_stage(host, id, cost, likelihood);
        stage.action = Action::Scenario {
            command: command("/bin/vsession-scenario"),
            scenario: "hidden-flow".to_owned(),
            expectation: glance_gate::stage::ScenarioExpectation::Pass,
        };
        stages.push(stage);
    }
    StageTable {
        preflight: Vec::new(),
        stages,
        deferred: Vec::new(),
    }
}

fn hidden_stage(host: &Host, id: &str, cost_ms: u64, likelihood: u8) -> Stage {
    let _ = host;
    Stage {
        id: id.to_owned(),
        name: id.to_owned(),
        tier: Tier::Hidden,
        group: StageGroup::HiddenGate,
        phase: Phase::Normal,
        order: None,
        inputs: vec![Input::Constant("test/v1".to_owned())],
        resources: Resources::NONE,
        cost_ms,
        likelihood,
        exclusivity: Exclusivity::HIDDEN,
        timeout_ms: 5_000,
        repeats: 1,
        starts_session: true,
        proves: "test".to_owned(),
        failure_class: FailureClass::Product,
        exit_classes: Vec::new(),
        covers: Vec::new(),
        optional: false,
        evidence_only: false,
        storable: Storable::Storable,
        evidence: Vec::new(),
        warn_only: false,

        certification: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: None,
        action: Action::Command {
            command: CommandSpec::new(support::true_program()),
        },
    }
}

fn memory_stage() -> Stage {
    let mut stage = hidden_stage(&host(glance_gate::plan::HostOs::MacOs), "memory", 1_000, 1);
    stage.tier = Tier::Visible;
    stage.group = StageGroup::HiddenMemory;
    stage.evidence_only = true;
    stage.exclusivity = Exclusivity::VISIBLE;
    stage
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[test]
fn the_clock_and_executor_are_the_only_time_and_process_seams() {
    fn assert_clock<T: Clock>() {}
    fn assert_guard<T: Guard>() {}
    fn assert_journal<T: Journal>() {}
    assert_clock::<VirtualClock>();
    assert_guard::<ScriptedGuard>();
    assert_journal::<RecordingJournal>();
}

#[test]
fn a_selected_script_stage_is_run_by_the_default() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let selection = select(
        &table,
        &real_workspace(),
        &["crates/glance-macos/src/settings_window.rs".to_owned()],
    );
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-macos/src/settings_window.rs".to_owned()],
    )
    .expect("quick plan");
    assert!(!selection.stages.is_empty());
    let hidden = quick.hidden.as_ref().expect("a hidden plan");
    assert!(
        hidden
            .stages
            .iter()
            .any(|planned| planned.stage.id == "script.settings-seam"),
        "{:?}",
        hidden.stages
    );
}

#[test]
fn quick_plan_uses_the_quick_app_for_the_fixed_role() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.expect("hidden plan");
    assert_eq!(hidden.host.app.fixed, quick_app_dir(&root()));
    assert!(
        hidden
            .host
            .app
            .fixed
            .to_string_lossy()
            .contains("GlanceQuick.app")
    );
}

#[test]
fn quick_plan_strips_the_app_not_quick_and_unused_canary_preflights() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let hidden = quick.hidden.as_ref().expect("hidden plan");
    assert!(!hidden.preflight.iter().any(|check| {
        check.id == "preflight.app.not-quick"
            || matches!(check.spec, PreflightSpec::AppNotQuick { .. })
    }));
    for id in [
        "preflight.canary.reg027",
        "preflight.canary.reg076",
        "preflight.canary.activation",
    ] {
        assert!(
            !hidden.preflight.iter().any(|check| check.id == id),
            "{id} must be stripped when no stage uses its canary app"
        );
    }
    for id in [
        "preflight.app.production-path",
        "preflight.app.exists",
        "preflight.app.not-running",
        "preflight.app.bundle-id",
    ] {
        assert!(
            hidden.preflight.iter().any(|check| check.id == id),
            "{id} must stay in the quick preflight: {:?}",
            hidden
                .preflight
                .iter()
                .map(|check| check.id.as_str())
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(hidden.preflight.len(), table.preflight.len() - 4);
}

#[test]
fn quick_first_without_canary_stages_strips_all_three_canary_preflights() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    for id in [
        "preflight.canary.reg027",
        "preflight.canary.reg076",
        "preflight.canary.activation",
    ] {
        assert!(
            table.preflight.iter().any(|check| check.id == id),
            "the catalog table has {id}"
        );
    }
    let mut request = request();
    request.first = true;
    let quick = plan_for(
        &request,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-macos/src/settings_window.rs".to_owned()],
    )
    .expect("quick first plan");
    let hidden = quick.hidden.as_ref().expect("hidden plan");
    for id in [
        "preflight.canary.reg027",
        "preflight.canary.reg076",
        "preflight.canary.activation",
    ] {
        assert!(
            !hidden.preflight.iter().any(|check| check.id == id),
            "{id} must be stripped for a quick --first Settings edit"
        );
    }
}

#[test]
fn quick_keeps_the_canary_preflight_when_its_canary_stage_is_selected() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    // An unmapped change selects every hidden stage, including the canary-app stages, so all
    // three canary preflights stay.
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/lib.rs".to_owned()],
    )
    .expect("quick everything plan");
    let hidden = quick.hidden.as_ref().expect("hidden plan");
    for id in [
        "preflight.canary.reg027",
        "preflight.canary.reg076",
        "preflight.canary.activation",
    ] {
        assert!(
            hidden.preflight.iter().any(|check| check.id == id),
            "{id} must stay when a canary stage is selected"
        );
    }
    // A table with only the REG-027 canary stage keeps only its own canary preflight.
    let reg027 = table
        .stages
        .iter()
        .find(|stage| stage.id == "scenario.reg027.canary")
        .cloned()
        .expect("REG-027 canary stage");
    let only_reg027 = StageTable {
        preflight: table.preflight.clone(),
        stages: vec![reg027],
        deferred: Vec::new(),
    };
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &only_reg027,
        &host,
        &["crates/glance-ui/src/lib.rs".to_owned()],
    )
    .expect("quick REG-027 canary plan");
    let hidden = quick.hidden.as_ref().expect("hidden plan");
    assert!(
        hidden
            .preflight
            .iter()
            .any(|check| check.id == "preflight.canary.reg027"),
        "the selected canary's preflight must stay"
    );
    for id in ["preflight.canary.reg076", "preflight.canary.activation"] {
        assert!(
            !hidden.preflight.iter().any(|check| check.id == id),
            "{id} must be stripped when its canary stage is not selected"
        );
    }
}

#[test]
fn the_hidden_gate_keeps_the_app_not_quick_preflight_for_non_quick_runs() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = hidden_gate(&host);
    let check = table
        .preflight
        .iter()
        .find(|check| check.id == "preflight.app.not-quick")
        .expect("the catalog keeps preflight.app.not-quick for non-quick runs");
    assert_eq!(
        check.spec,
        PreflightSpec::AppNotQuick {
            app: host.app.fixed.to_string_lossy().into_owned(),
        }
    );
}

#[test]
fn the_hidden_gate_keeps_all_three_canary_preflights() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = hidden_gate(&host);
    for id in [
        "preflight.canary.reg027",
        "preflight.canary.reg076",
        "preflight.canary.activation",
    ] {
        assert!(
            table.preflight.iter().any(|check| check.id == id),
            "the catalog keeps {id} for non-quick runs"
        );
    }
}

#[test]
fn quick_without_app_resolves_to_the_quick_app_in_plan_and_preflight() {
    let request = request();
    assert!(request.app.is_none(), "the default request has no --app");
    let host = glance_gate::cli::host_for(request.root.clone(), Some(request.app_dir()));
    let table = hidden_gate(&host);
    let quick = plan_for(
        &request,
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let expected = quick_app_dir(&root());
    let expected_text = expected.to_string_lossy().into_owned();
    assert!(!expected.as_os_str().is_empty());
    assert_eq!(quick.app, expected);
    let hidden = quick.hidden.as_ref().expect("hidden plan");
    assert_eq!(hidden.host.app.fixed, expected);
    let app_check = |id: &str| {
        hidden
            .preflight
            .iter()
            .find(|check| check.id == id)
            .unwrap_or_else(|| panic!("{id} missing"))
    };
    match &app_check("preflight.app.exists").spec {
        PreflightSpec::PathExists { path } => assert_eq!(path, &expected_text),
        other => panic!("preflight.app.exists spec: {other:?}"),
    }
    match &app_check("preflight.app.not-running").spec {
        PreflightSpec::NoRunningAppUnder { app } => assert_eq!(app, &expected_text),
        other => panic!("preflight.app.not-running spec: {other:?}"),
    }
    match &app_check("preflight.app.production-path").spec {
        PreflightSpec::PathPrefixRefused { path, .. } => assert_eq!(path, &expected_text),
        other => panic!("preflight.app.production-path spec: {other:?}"),
    }
    match &app_check("preflight.app.bundle-id").spec {
        PreflightSpec::BundleIdNot { app, .. } => assert_eq!(app, &expected_text),
        other => panic!("preflight.app.bundle-id spec: {other:?}"),
    }
}

#[test]
fn quick_cli_dry_run_without_app_uses_the_quick_app_dir() {
    let fixture = PathBuf::from("/tmp/opencode/glance-quick-fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["quick", "--dry-run", "--json", "--base", "HEAD", "--root"])
        .arg(root())
        .env_remove("VSESSION_FIXED")
        .env("VSESSION_CANARY027", fixture.join("GlanceCanary027.app"))
        .env("VSESSION_PRE076", fixture.join("GlanceE2EPre076.app"))
        .env(
            "VSESSION_CANARY_ACT",
            fixture.join("GlanceActivationCanary.app"),
        )
        .env("GLANCE_GATE_RELEASE_APP", fixture.join("Glance.app"))
        .output()
        .expect("run glance-gate quick --dry-run --json");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).expect("quick plan JSON");
    let expected = quick_app_dir(&root());
    assert!(!expected.as_os_str().is_empty());
    assert_eq!(
        plan["app"].as_str(),
        Some(expected.to_string_lossy().as_ref())
    );
}

#[test]
fn a_failed_build_stops_before_the_hidden_stages() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = FakeExecutor::default();
    for _ in 0..(1 + quick.checks.len()) {
        executor = executor.with_execution(FakeExecution::pass("ok\n"));
    }
    executor = executor.with_execution(FakeExecution::fail(2));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert_eq!(report.steps.len(), 2 + quick.checks.len());
    assert!(
        report
            .steps
            .iter()
            .take(1 + quick.checks.len())
            .all(|step| step.verdict.is_pass())
    );
    assert!(!report.steps.last().expect("build step").verdict.is_pass());
    assert!(report.hidden.is_none());
    assert_eq!(report.exit_code, 1);
}

#[test]
fn a_hand_built_plan_with_a_quick_app_and_a_visible_stage_is_refused() {
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-quick-plan-{}-{}",
        std::process::id(),
        unique()
    ));
    std::fs::create_dir_all(dir.join("Contents/Resources")).expect("create");
    std::fs::write(dir.join(BUILD_MARKER), BUILD_MARKER_VALUE).expect("marker");
    let mut host = host(glance_gate::plan::HostOs::MacOs);
    host.app.fixed = dir;
    let table = StageTable {
        preflight: Vec::new(),
        stages: vec![memory_stage()],
        deferred: Vec::new(),
    };
    let plan = plan(
        &table,
        &Request {
            mode: Mode::Visible,
            approval: Some(AwayApproval::new("away").expect("token")),
            run_id: "refuse".to_owned(),
        },
        &host,
    )
    .expect("plan");
    assert!(quick_build_refusal(&plan).is_some());
}

#[test]
fn an_unreached_stage_is_still_in_the_not_run_table() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    assert!(quick.not_run.iter().any(|entry| {
        entry.stage_id == "scenario.reg-t155.fixed" && entry.reason == NotRunReason::Unaffected
    }));
}

#[test]
fn a_step_records_its_elapsed_time_from_the_clock() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = executor_for(&quick, &hidden_executions(&quick));
    let mut clock = VirtualClock {
        now_ms: 1_000,
        sleeps: Vec::new(),
    };
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(report.steps[0].duration_ms > 0);
    assert!(report.elapsed_ms >= report.steps.iter().map(|s| s.duration_ms).sum::<u64>());
}

#[test]
fn a_failed_logic_check_is_a_product_failure_and_a_missing_program_is_harness() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: ExitStatus {
            code: None,
            signal: Some(9),
        },
        running_polls: 0,
    });
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(matches!(
        report.outcome,
        QuickOutcome::Fail(Verdict::Fail {
            class: FailureClass::Product,
            ..
        })
    ));

    let mut executor = FakeExecutor::default();
    executor.start_failure = Some(glance_gate::executor::ExecutorError::missing_program(
        "missing",
    ));
    let mut clock = VirtualClock::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(matches!(
        report.outcome,
        QuickOutcome::Fail(Verdict::Fail {
            class: FailureClass::Harness,
            ..
        })
    ));
}

struct AlwaysStored {
    lookups: usize,
}

impl StoredVerdicts for AlwaysStored {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError> {
        self.lookups += 1;
        Ok(Lookup {
            pass: Some(StoredPass {
                schema: glance_gate::stored::STORE_SCHEMA_VERSION,
                key: key.as_str().to_owned(),
                stage_id: "stored".to_owned(),
                run_id: "earlier".to_owned(),
                recorded_unix_ms: 1,
                inputs: Vec::new(),
                tools: std::collections::BTreeMap::new(),
                evidence: Vec::new(),
                harness_protocol: 4,
                gate_version: "1.3.5".to_owned(),
            }),
            ignored: Vec::new(),
        })
    }

    fn record(&mut self, _pass: StoredPass) -> Result<(), StoreError> {
        Ok(())
    }

    fn remove(&mut self, _key: &StageKey) -> Result<(), StoreError> {
        Ok(())
    }
}

#[test]
fn a_stored_hidden_pass_is_used_without_starting_the_hidden_stage() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    let mut executor = executor_for(&quick, &[]);
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let mut store = AlwaysStored { lookups: 0 };
    let mut observer = SilentObserver;
    let report = run(
        &quick,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &mut observer,
        Some(&mut store),
    );
    assert!(report.outcome.is_pass());
    assert_eq!(store.lookups, 1);
    assert_eq!(
        executor.start_priority.len(),
        2 + quick.checks.len(),
        "only the command steps may start"
    );
    let hidden = report.hidden.expect("hidden");
    assert!(hidden.stages[0].stored.is_some());
}

fn swift_literal<'a>(text: &'a str, before: &str) -> &'a str {
    let start = text
        .find(before)
        .expect("the rule is still in VSSession.swift")
        + before.len();
    let rest = &text[start..];
    let end = rest.find('"').expect("a closing quote");
    &rest[..end]
}

#[test]
fn the_quick_bundle_id_and_app_path_follow_the_vsession_tool_rule() {
    // The rule is not ours to invent: VSSession.swift refuses a bundle id and an app path, and
    // a quick build that misses it fails only after the whole build. Read the real rule here so
    // the constant and the rule cannot drift apart.
    const SESSION: &str = include_str!("../../../tools/vsession/ctl/Sources/VSSession.swift");
    let id_prefix = swift_literal(SESSION, "identity.bundleID.hasPrefix(\"");
    let allowed_line = SESSION
        .lines()
        .find(|line| line.contains("appendingPathComponent(\"dev/glance-v13\""))
        .expect("the allowed root is still in VSSession.swift");
    let allowed_component = swift_literal(allowed_line, "appendingPathComponent(\"");
    assert!(
        glance_gate::quick::QUICK_BUNDLE_ID.starts_with(id_prefix),
        "{} must start with {id_prefix} (VSSession.swift)",
        glance_gate::quick::QUICK_BUNDLE_ID
    );
    assert_ne!(
        glance_gate::quick::QUICK_BUNDLE_ID,
        "com.heyimteee.glance",
        "a quick build must never share the production identity"
    );

    let home = PathBuf::from("/home/tester");
    let allowed_root = home.join(allowed_component);
    let app = quick_app_dir(&allowed_root.join("wt-quick"));
    assert_eq!(
        glance_gate::quick::app_path_refusal(&app, &home),
        None,
        "a checkout under the tool's allowed root must pass"
    );

    let outside = PathBuf::from("/home/tester/dev/glance-v13-work/wt-gates/fix");
    let refusal = glance_gate::quick::app_path_refusal(&quick_app_dir(&outside), &home)
        .expect("a checkout outside the allowed root must be refused before the build");
    assert!(refusal.contains(&allowed_root.to_string_lossy().into_owned()));
    assert!(
        refusal.contains("--app") || refusal.contains("move the checkout"),
        "the refusal must name the fix: {refusal}"
    );

    let script: &str = include_str!("../../../scripts/bundle-macos-quick.sh");
    assert!(
        script.contains(&format!(
            "GLANCE_QUICK_BUNDLE_ID:-{}}}",
            glance_gate::quick::QUICK_BUNDLE_ID
        )),
        "scripts/bundle-macos-quick.sh's default must be the same id"
    );
}

#[test]
fn the_hidden_step_is_a_normal_run_with_stored_verdicts_allowed() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = one_stage_table(&host, "hidden.consistency");
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &["crates/glance-ui/src/notch_shell.rs".to_owned()],
    )
    .expect("quick plan");
    // The run is the same `run_with` interface; a stored pass is served before a process starts.
    let mut executor = executor_for(&quick, &hidden_executions(&quick));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let report = run_quick(&quick, &mut executor, &mut clock, &mut guard, &mut journal);
    assert!(report.outcome.is_pass());
    let hidden = report.hidden.expect("hidden");
    assert_eq!(hidden.stages.len(), 1);
    assert!(matches!(hidden.stages[0].status, StageOutcome::Pass));
}

#[test]
fn a_live_test_that_quick_does_not_run_is_nothing_checked_not_a_pass() {
    let host = host(glance_gate::plan::HostOs::MacOs);
    let table = real_table(&host);
    let live = "crates/glance-macos/tests/settings_key_policy_live.rs";
    let quick = plan_for(
        &request(),
        &real_workspace(),
        &table,
        &host,
        &[live.to_owned()],
    )
    .expect("quick plan");
    assert!(quick.selection.stages.is_empty());
    assert!(
        quick.selection.unchecked.iter().any(|path| path == live),
        "the live test is named as unchecked: {:?}",
        quick.selection.unchecked
    );
    let mut executor = executor_for(&quick, &[]);
    let report = run_quick(
        &quick,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(
        !report.outcome.is_pass(),
        "a live test quick does not build is not a pass: {:?}",
        report.outcome
    );
    assert_eq!(report.outcome.class_name(), "nothing_checked");
    assert_eq!(report.exit_code, 4);
    assert!(
        report
            .not_run
            .iter()
            .any(|entry| entry.stage_id == "script.settings-matrix"),
        "no hidden stage ran, so every stage is named not run"
    );
}
