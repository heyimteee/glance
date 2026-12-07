//! Nightly repeats at the runner's seam: a fake executor, a scripted guard and a virtual clock.
//! The tests observe decisions and records, never process details.

mod support;

use glance_gate::catalog::hidden_gate;
use std::collections::BTreeMap;

use glance_gate::executor::{Executor, ExitStatus, Interrupt, Priority};
use glance_gate::guard::{GuardSnapshot, WatcherHealth};
use glance_gate::journal::{Journal, JournalError, JournalEvent};
use glance_gate::nightly::{
    BatteryState, DirectoryEvidence, EvidenceSink, LimitsProbe, Nightly, NightlyJournal,
    NightlyOptions, NightlyPlan, NightlyStage, StopReason, plan_nightly,
};
use glance_gate::plan::{HostOs, StageTable};
use glance_gate::preflight::{PreflightCheck, PreflightFailure, PreflightSpec};
use glance_gate::stage::{Action, Phase, Stage, StageGroup, Tier};
use glance_gate::stored::ResolvedInput;
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_PRODUCT, FailureClass};

use support::{FakeExecution, FakeExecutor, ScriptedGuard, VirtualClock, healthy, host, stage};

fn table(stages: Vec<Stage>) -> StageTable {
    StageTable {
        preflight: Vec::new(),
        stages,
        deferred: Vec::new(),
    }
}

fn cell<T: std::fmt::Debug>(value: Result<T, impl std::fmt::Debug>) -> T {
    assert!(value.is_ok(), "unexpected error: {value:?}");
    value.expect("checked above")
}

fn catalog_plan() -> NightlyPlan {
    cell(plan_nightly(
        &hidden_gate(&host(HostOs::MacOs)),
        &host(HostOs::MacOs),
    ))
}

fn hidden_plan(stages: Vec<Stage>) -> NightlyPlan {
    cell(plan_nightly(&table(stages), &host(HostOs::MacOs)))
}

fn options(seed: u64, rounds: u32) -> NightlyOptions {
    NightlyOptions {
        run_id: format!("night-{seed}"),
        seed,
        replay: None,
        max_rounds: rounds,
        max_duration_ms: 60 * 60 * 1000,
        min_free_bytes: 0,
        min_battery_percent: 0,
        max_identical_failures: 3,
        user_idle_ms: 0,
        pause_poll_ms: 1_000,
        evidence_file_bytes: 64 * 1024,
        evidence_total_bytes: 4 * 1024 * 1024,
    }
}

#[derive(Default)]
struct RecordingNightlyJournal {
    events: Vec<JournalEvent>,
    nightly: Vec<glance_gate::nightly::NightlyEvent>,
}

impl Journal for RecordingNightlyJournal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        self.events.push(event);
        Ok(())
    }
}

impl NightlyJournal for RecordingNightlyJournal {
    fn record_nightly(
        &mut self,
        event: glance_gate::nightly::NightlyEvent,
    ) -> Result<(), JournalError> {
        self.nightly.push(event);
        Ok(())
    }
}

struct NoEvidence;
impl EvidenceSink for NoEvidence {
    fn write(&mut self, _name: &str, _text: &str) -> Result<String, String> {
        Ok("memory:ignored".to_owned())
    }
}

/// A fake executor that changes one app fingerprint after a resolve-call count, so a build
/// change can land during a stage or between two stages.
struct ChangingExecutor<'a> {
    inner: &'a mut FakeExecutor,
    calls: usize,
    change_at: usize,
    retire_calls: Vec<bool>,
}

impl Executor for ChangingExecutor<'_> {
    fn preflight(
        &mut self,
        check: &PreflightCheck,
    ) -> Result<glance_gate::preflight::PreflightResult, glance_gate::executor::ExecutorError> {
        self.inner.preflight(check)
    }

    fn resolve(
        &mut self,
        inputs: &[glance_gate::stage::Input],
        declared_env: &BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, glance_gate::executor::ExecutorError> {
        self.calls += 1;
        if self.calls >= self.change_at {
            return Ok(vec![
                ResolvedInput::fact("app.fixed", "build-new"),
                ResolvedInput::fact("tool.vsession-scenario", "tool-old"),
            ]);
        }
        self.inner.resolve(inputs, declared_env)
    }

    fn forget_inputs(&mut self) {
        self.inner.forget_inputs();
    }

    fn start(
        &mut self,
        command: &glance_gate::stage::CommandSpec,
        priority: Priority,
    ) -> Result<glance_gate::executor::ProcessHandle, glance_gate::executor::ExecutorError> {
        self.inner.start(command, priority)
    }

    fn poll(
        &mut self,
        handle: &glance_gate::executor::ProcessHandle,
    ) -> Result<glance_gate::executor::Poll, glance_gate::executor::ExecutorError> {
        self.inner.poll(handle)
    }

    fn output(
        &mut self,
        handle: &glance_gate::executor::ProcessHandle,
    ) -> Result<String, glance_gate::executor::ExecutorError> {
        self.inner.output(handle)
    }

    fn artifact(
        &mut self,
        check: &glance_gate::stage::ArtifactCheck,
    ) -> Result<Vec<glance_gate::stage::CheckFinding>, glance_gate::executor::ExecutorError> {
        self.inner.artifact(check)
    }

    fn write_text(
        &mut self,
        path: &str,
        text: &str,
    ) -> Result<(), glance_gate::executor::ExecutorError> {
        self.inner.write_text(path, text)
    }

    fn evidence(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<glance_gate::stored::EvidenceDigest>, glance_gate::executor::ExecutorError>
    {
        self.inner.evidence(paths)
    }

    fn stop(
        &mut self,
        handle: &glance_gate::executor::ProcessHandle,
        mode: glance_gate::executor::StopMode,
    ) -> Result<(), glance_gate::executor::ExecutorError> {
        self.inner.stop(handle, mode)
    }

    fn cleanup_all(&mut self) -> Result<(), glance_gate::executor::ExecutorError> {
        self.inner.cleanup_all()
    }

    fn session_stop(
        &mut self,
        command: &glance_gate::stage::CommandSpec,
    ) -> Result<(), glance_gate::executor::ExecutorError> {
        self.inner.session_stop(command)
    }

    fn interrupted(&mut self) -> Option<Interrupt> {
        self.inner.interrupted()
    }

    fn dropped_environment(&mut self) -> Vec<String> {
        self.inner.dropped_environment()
    }

    fn retire(
        &mut self,
        handle: &glance_gate::executor::ProcessHandle,
        keep: bool,
    ) -> Option<String> {
        self.retire_calls.push(keep);
        self.inner.retire(handle, keep)
    }
}

#[derive(Default)]
struct FakeLimits {
    free_bytes: u64,
    battery: Option<BatteryState>,
    disk_reads: usize,
    disk_error: Option<String>,
}

impl LimitsProbe for FakeLimits {
    fn free_bytes(&mut self) -> Result<u64, String> {
        self.disk_reads += 1;
        match &self.disk_error {
            Some(error) => Err(error.clone()),
            None => Ok(self.free_bytes),
        }
    }

    fn battery(&mut self) -> BatteryState {
        self.battery.unwrap_or(BatteryState::Unknown)
    }
}

struct Harness {
    executor: FakeExecutor,
    clock: VirtualClock,
    guard: ScriptedGuard,
    journal: RecordingNightlyJournal,
    evidence: Box<dyn EvidenceSink>,
    limits: FakeLimits,
}

impl Harness {
    fn new(executions: Vec<FakeExecution>) -> Self {
        Self {
            executor: FakeExecutor {
                executions,
                ..FakeExecutor::default()
            },
            clock: VirtualClock::default(),
            guard: ScriptedGuard::healthy(),
            journal: RecordingNightlyJournal::default(),
            evidence: Box::new(NoEvidence),
            limits: FakeLimits {
                free_bytes: u64::MAX,
                battery: None,
                disk_reads: 0,
                disk_error: None,
            },
        }
    }

    fn run(
        &mut self,
        plan: &NightlyPlan,
        options: NightlyOptions,
    ) -> glance_gate::nightly::NightlyReport {
        let mut nightly = Nightly::new(
            plan,
            options,
            &mut self.executor,
            &mut self.clock,
            &mut self.guard,
            &mut self.journal,
            self.evidence.as_mut(),
            &mut self.limits,
        );
        nightly.run()
    }
}

#[test]
fn a_nightly_stage_is_hidden_by_type_and_refuses_away_approval() {
    let hidden = stage("hidden", Tier::Hidden, Phase::Normal, 3, 100);
    assert!(NightlyStage::new(hidden).is_ok());

    let visible = stage("visible", Tier::Visible, Phase::Normal, 3, 100);
    assert!(NightlyStage::new(visible).is_err());

    let real = stage("real", Tier::RealCursor, Phase::Normal, 3, 100);
    assert!(NightlyStage::new(real).is_err());

    let headless = stage("headless", Tier::Headless, Phase::Normal, 3, 100);
    assert!(NightlyStage::new(headless).is_err());

    let mut mislabelled = stage("mislabelled", Tier::Hidden, Phase::Normal, 3, 100);
    mislabelled.exclusivity = glance_gate::stage::Exclusivity::VISIBLE_SERIAL;
    assert!(NightlyStage::new(mislabelled).is_err());
}

#[test]
fn a_nightly_plan_keeps_only_hidden_stages_and_never_the_soak_or_evidence_only_work() {
    let mut soak = stage("soak.chained-10", Tier::Hidden, Phase::Normal, 1, 100);
    soak.group = StageGroup::Soak;
    let mut evidence = stage("memory.evidence", Tier::Hidden, Phase::Evidence, 1, 100);
    evidence.evidence_only = true;
    let table = table(vec![
        stage("one", Tier::Hidden, Phase::Normal, 5, 100),
        stage("visible", Tier::Visible, Phase::Normal, 1, 100),
        stage("real", Tier::RealCursor, Phase::Normal, 1, 100),
        soak,
        evidence,
    ]);

    let plan = cell(plan_nightly(&table, &host(HostOs::MacOs)));
    let ids: Vec<&str> = plan
        .stages()
        .iter()
        .map(|stage| stage.stage().id.as_str())
        .collect();
    assert_eq!(ids, vec!["one"]);
}

#[test]
fn the_catalog_night_has_no_soak_and_lists_the_deferred_leak_stage() {
    let plan = catalog_plan();
    assert!(
        plan.stages()
            .iter()
            .all(|stage| stage.stage().tier == Tier::Hidden)
    );
    assert!(
        !plan
            .stages()
            .iter()
            .any(|stage| stage.stage().id == "soak.chained-10")
    );
    assert!(
        plan.deferred()
            .iter()
            .any(|entry| entry.stage.id == "release-gate.hidden-memory")
    );
    let leak = plan.deferred_leak();
    assert_eq!(leak.stage_id, "nightly.leak-slope");
    assert!(leak.existing_tool.contains("verify-release-gate.sh"));
    assert!(leak.existing_output.contains("GATE_CHURN_FAST_MALLOC"));
    assert!(leak.exact_change.contains("--churn-only"));
    assert!(leak.reason.contains("ADR 0006"));
}

#[test]
fn the_same_round_seed_repeats_the_same_order_and_scenario_seeds() {
    let plan = catalog_plan();
    let first = plan.ordered_stages(0x1234_5678);
    let second = plan.ordered_stages(0x1234_5678);
    let ids_first: Vec<&str> = first.iter().map(|stage| stage.id.as_str()).collect();
    let ids_second: Vec<&str> = second.iter().map(|stage| stage.id.as_str()).collect();
    assert_eq!(ids_first, ids_second);

    let different = plan.ordered_stages(0x8765_4321);
    let ids_different: Vec<&str> = different.iter().map(|stage| stage.id.as_str()).collect();
    assert_ne!(ids_first, ids_different);
}

#[test]
fn the_round_seed_shuffles_inside_a_phase_and_keeps_the_gate_phase_order() {
    let plan = catalog_plan();
    let order = plan.ordered_stages(0x1234_5678);
    let phases: Vec<glance_gate::stage::Phase> = order.iter().map(|stage| stage.phase).collect();
    assert!(
        phases.windows(2).all(|pair| pair[0] <= pair[1]),
        "prepare stages first, the focus probe last"
    );
    assert_eq!(
        order.first().map(|stage| stage.id.as_str()),
        Some("hidden.consistency")
    );
    assert_eq!(
        order.last().map(|stage| stage.id.as_str()),
        Some("probe.focus.end")
    );
    let normal: Vec<&str> = order
        .iter()
        .filter(|stage| stage.phase == glance_gate::stage::Phase::Normal)
        .map(|stage| stage.id.as_str())
        .collect();
    let normal_sorted = {
        let mut sorted = normal.clone();
        sorted.sort_unstable();
        sorted
    };
    assert_ne!(
        normal, normal_sorted,
        "normal stages are shuffled by the seed"
    );
}

#[test]
fn only_a_tool_that_already_accepts_a_seed_gets_one_and_the_value_is_recorded() {
    let plan = catalog_plan();
    let order = plan.ordered_stages(42);
    let seeded: Vec<&Stage> = order
        .iter()
        .filter(|stage| {
            matches!(&stage.action, glance_gate::stage::Action::Command { command }
                if command.env.contains_key("VSESSION_REPRO_SEED"))
        })
        .collect();
    assert_eq!(seeded.len(), 1, "only the clipping repro accepts a seed");
    let stage = seeded[0];
    assert_eq!(stage.id, "script.settings-clipping");
    let Action::Command { command } = &stage.action else {
        panic!("command stage");
    };
    let value = command.env.get("VSESSION_REPRO_SEED").expect("seed");
    assert_ne!(value, "105", "the round seed replaces the fixed default");
    let input = stage
        .inputs
        .iter()
        .find_map(|input| match input {
            glance_gate::stage::Input::Constant(value)
                if value.starts_with("VSESSION_REPRO_SEED=") =>
            {
                Some(value.clone())
            }
            _ => None,
        })
        .expect("the seed input is recorded beside the command");
    assert_eq!(input, format!("VSESSION_REPRO_SEED={value}"));
}

fn in_use() -> GuardSnapshot {
    let mut snapshot = healthy();
    snapshot.microphone = glance_gate::guard::DeviceUse::InUse;
    snapshot
}

fn violation() -> GuardSnapshot {
    let mut snapshot = healthy();
    snapshot.hidden_watcher = WatcherHealth::Violation;
    snapshot
}

fn used_mac() -> GuardSnapshot {
    let mut snapshot = healthy();
    snapshot.hid_idle = Some(5_000_000_000);
    snapshot
}

fn idle_mac() -> GuardSnapshot {
    let mut snapshot = healthy();
    snapshot.hid_idle = Some(120_000_000_000);
    snapshot
}

#[test]
fn a_night_runs_every_stage_once_in_the_seeded_order_at_background_priority() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
        stage("c", Tier::Hidden, Phase::Normal, 3, 100),
    ]);
    let mut harness = Harness::new(vec![
        FakeExecution::pass(""),
        FakeExecution::pass(""),
        FakeExecution::pass(""),
    ]);

    let report = harness.run(&plan, options(7, 1));

    assert_eq!(report.runs, 3);
    assert_eq!(report.passes, 3);
    assert_eq!(report.product_failures, 0);
    assert_eq!(report.harness_failures, 0);
    assert_eq!(report.environment, 0);
    assert_eq!(report.exit_code(), 0);
    assert!(report.stopped.is_none());
    let expected: Vec<String> = plan
        .ordered_stages(report.rounds[0].seed)
        .iter()
        .map(|stage| stage.id.clone())
        .collect();
    assert_eq!(report.rounds[0].order, expected);
    assert_eq!(
        harness.executor.start_priority,
        vec![Priority::Background; 3],
        "the nightly lane is always background, not only during a call"
    );
    assert!(
        harness
            .journal
            .events
            .iter()
            .filter_map(|event| match event {
                JournalEvent::StageStarted { priority, .. } => Some(*priority),
                _ => None,
            })
            .all(|priority| priority == Priority::Background),
        "the journal records the lane the process actually got"
    );
    assert!(harness.executor.started.is_empty());
    assert!(harness.executor.stop_calls.is_empty());
    assert!(
        harness
            .journal
            .events
            .iter()
            .filter_map(|event| match event {
                JournalEvent::StageFinished {
                    stored, recorded, ..
                } => Some((stored.clone(), *recorded)),
                _ => None,
            })
            .all(|(stored, recorded)| stored.is_none() && !recorded),
        "a nightly run never reads or records a stored verdict"
    );
    assert!(matches!(
        harness.journal.nightly.first(),
        Some(glance_gate::nightly::NightlyEvent::Started { .. })
    ));
    assert!(matches!(
        harness.journal.nightly.last(),
        Some(glance_gate::nightly::NightlyEvent::Finished { .. })
    ));
}

#[test]
fn replaying_a_round_seed_repeats_that_exact_round() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
        stage("c", Tier::Hidden, Phase::Normal, 3, 100),
        stage("d", Tier::Hidden, Phase::Normal, 2, 100),
    ]);
    let mut first = Harness::new(vec![FakeExecution::pass(""); 8]);
    let night = first.run(&plan, options(11, 2));
    let second_round = night.rounds[1].clone();

    let mut replay = Harness::new(vec![FakeExecution::pass(""); 4]);
    let mut replay_options = options(0, 1);
    replay_options.replay = Some(second_round.seed);
    let report = replay.run(&plan, replay_options);

    assert_eq!(report.replay, Some(second_round.seed));
    assert_eq!(report.rounds.len(), 1);
    assert_eq!(report.rounds[0].seed, second_round.seed);
    assert_eq!(report.rounds[0].order, second_round.order);
    assert_eq!(report.rounds[0].scenario_seeds, second_round.scenario_seeds);
    assert!(matches!(
        replay.journal.nightly.first(),
        Some(glance_gate::nightly::NightlyEvent::Started {
            replay: Some(_),
            ..
        })
    ));
}

#[test]
fn a_changed_observation_does_not_add_new_keys_to_the_baseline() {
    let mut build = glance_gate::nightly::BuildIdentity::default();
    assert!(
        build
            .observe(&[ResolvedInput::fact("app.fixed", "old").record()])
            .is_none()
    );
    let change = build
        .observe(&[
            ResolvedInput::fact("tool.new", "new-tool").record(),
            ResolvedInput::fact("app.fixed", "new").record(),
        ])
        .expect("the app changed");
    assert_eq!(change.key, "app.fixed");
    assert!(
        !build.tools.contains_key("tool.new"),
        "the discarded observation must not join the reported build"
    );
    assert_eq!(build.app.get("app.fixed"), Some(&"old".to_owned()));
}

#[test]
fn the_report_names_the_app_and_tools_it_describes() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![FakeExecution::pass("")]);
    harness.executor.resolved = vec![
        ResolvedInput::fact("app.fixed", "app-aaa"),
        ResolvedInput::fact("tool.vsession-scenario", "tool-bbb"),
        ResolvedInput::fact("constant.0", "not-a-build-input"),
    ];

    let report = harness.run(&plan, options(73, 1));

    assert_eq!(
        report.build.app.get("app.fixed"),
        Some(&"app-aaa".to_owned())
    );
    assert_eq!(
        report.build.tools.get("tool.vsession-scenario"),
        Some(&"tool-bbb".to_owned())
    );
    assert!(report.build.fingerprint().is_some());
    assert_eq!(report.runs, 1);
}

#[test]
fn a_night_deletes_stage_output_and_keeps_the_bounded_evidence() {
    let directory =
        std::env::temp_dir().join(format!("glance-nightly-retire-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&directory));
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut inner = FakeExecutor {
        executions: vec![FakeExecution {
            output: "boom".to_owned(),
            exit: ExitStatus::success(7),
            running_polls: 0,
        }],
        ..FakeExecutor::default()
    };
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingNightlyJournal::default();
    let mut evidence = DirectoryEvidence::new(directory.clone(), 64 * 1024, 64 * 1024);
    let mut limits = FakeLimits {
        free_bytes: u64::MAX,
        ..FakeLimits::default()
    };
    let report = {
        let mut executor = ChangingExecutor {
            inner: &mut inner,
            calls: 0,
            change_at: usize::MAX,
            retire_calls: Vec::new(),
        };
        let report = Nightly::new(
            &plan,
            options(89, 1),
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut evidence,
            &mut limits,
        )
        .run();
        assert_eq!(
            executor.retire_calls,
            vec![false],
            "nightly forces deletion"
        );
        report
    };

    let failed = report
        .results
        .iter()
        .find(|run| run.class().is_some())
        .expect("failure");
    let path = failed.evidence.as_deref().expect("evidence path");
    let text = std::fs::read_to_string(path).expect("evidence file");
    assert!(
        text.contains("boom"),
        "the captured output survived the deletion"
    );
    drop(std::fs::remove_dir_all(&directory));
}

#[test]
fn a_build_change_during_a_stage_discards_that_result_and_ends_the_night() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut inner = FakeExecutor {
        executions: vec![FakeExecution::pass("")],
        resolved: vec![
            ResolvedInput::fact("app.fixed", "build-old"),
            ResolvedInput::fact("tool.vsession-scenario", "tool-old"),
        ],
        ..FakeExecutor::default()
    };
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingNightlyJournal::default();
    let mut evidence = NoEvidence;
    let mut limits = FakeLimits {
        free_bytes: u64::MAX,
        ..FakeLimits::default()
    };
    let report = {
        let mut executor = ChangingExecutor {
            inner: &mut inner,
            calls: 0,
            change_at: 2,
            retire_calls: Vec::new(),
        };
        Nightly::new(
            &plan,
            options(79, 1),
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut evidence,
            &mut limits,
        )
        .run()
    };

    assert_eq!(report.results.len(), 0, "the changed stage does not count");
    assert_eq!(report.runs, 0);
    assert!(matches!(
        report.stopped,
        Some(StopReason::BuildChanged { .. })
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert_eq!(
        report.build.app.get("app.fixed"),
        Some(&"build-old".to_owned())
    );
    assert_eq!(
        inner.start_priority.len(),
        1,
        "the stage ran, then was discarded"
    );
}

#[test]
fn a_build_change_between_stages_discards_the_next_stage() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut inner = FakeExecutor {
        executions: vec![FakeExecution::pass(""), FakeExecution::pass("")],
        resolved: vec![
            ResolvedInput::fact("app.fixed", "build-old"),
            ResolvedInput::fact("tool.vsession-scenario", "tool-old"),
        ],
        ..FakeExecutor::default()
    };
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingNightlyJournal::default();
    let mut evidence = NoEvidence;
    let mut limits = FakeLimits {
        free_bytes: u64::MAX,
        ..FakeLimits::default()
    };
    let report = {
        let mut executor = ChangingExecutor {
            inner: &mut inner,
            calls: 0,
            change_at: 4,
            retire_calls: Vec::new(),
        };
        Nightly::new(
            &plan,
            options(83, 1),
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut evidence,
            &mut limits,
        )
        .run()
    };

    assert_eq!(report.results.len(), 1, "only the first stage counts");
    assert_eq!(report.runs, 1);
    assert!(matches!(
        report.stopped,
        Some(StopReason::BuildChanged { .. })
    ));
    assert_eq!(
        report.build.app.get("app.fixed"),
        Some(&"build-old".to_owned())
    );
}

#[test]
fn a_plan_with_only_visible_work_has_no_night() {
    let table = table(vec![stage("visible", Tier::Visible, Phase::Normal, 3, 100)]);
    assert_eq!(
        plan_nightly(&table, &host(HostOs::MacOs)),
        Err(glance_gate::nightly::NightlyError::NoStages)
    );
}

#[test]
fn a_harness_failure_is_classed_and_does_not_end_the_night() {
    let mut first = stage("tool-a", Tier::Hidden, Phase::Normal, 5, 100);
    first.failure_class = FailureClass::Harness;
    let mut second = stage("tool-b", Tier::Hidden, Phase::Normal, 4, 100);
    second.failure_class = FailureClass::Harness;
    let plan = hidden_plan(vec![first, second]);
    let mut harness = Harness::new(vec![FakeExecution::fail(3), FakeExecution::fail(3)]);

    let report = harness.run(&plan, options(13, 1));

    assert_eq!(report.runs, 2);
    assert_eq!(report.passes, 0);
    assert_eq!(report.harness_failures, 2);
    assert_eq!(report.product_failures, 0);
    assert_eq!(report.exit_code(), glance_gate::verdict::EXIT_HARNESS);
    assert!(report.stopped.is_none());
}

#[test]
fn a_product_failure_is_recorded_with_its_seed_and_the_night_continues() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut harness = Harness::new(vec![FakeExecution::fail(1), FakeExecution::pass("")]);

    let report = harness.run(&plan, options(3, 1));

    assert_eq!(report.runs, 2);
    assert_eq!(report.passes, 1);
    assert_eq!(report.product_failures, 1);
    assert_eq!(report.exit_code(), EXIT_PRODUCT);
    assert!(
        report.stopped.is_none(),
        "a product failure does not end the night"
    );
    let failed = report
        .results
        .iter()
        .find(|run| run.class() == Some(FailureClass::Product))
        .expect("product failure");
    assert_eq!(failed.evidence.as_deref(), Some("memory:ignored"));
    let failure = harness
        .journal
        .nightly
        .iter()
        .find_map(|event| match event {
            glance_gate::nightly::NightlyEvent::Failure {
                round,
                seed,
                stage_id,
                class,
                evidence,
                ..
            } => Some((*round, *seed, stage_id.clone(), *class, evidence.clone())),
            _ => None,
        })
        .expect("failure journal record");
    assert_eq!(failure.0, 0);
    assert_eq!(failure.1, report.rounds[0].seed);
    assert_eq!(failure.2, failed.stage_id);
    assert_eq!(failure.3, FailureClass::Product);
    assert_eq!(failure.4, failed.evidence);
}

#[test]
fn a_call_starting_mid_stage_stops_it_as_environment_and_the_night_continues() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut harness = Harness::new(vec![
        FakeExecution {
            output: String::new(),
            exit: ExitStatus::success(0),
            running_polls: 40,
        },
        FakeExecution::pass(""),
    ]);
    harness.guard = ScriptedGuard::with_samples(vec![
        healthy(),
        healthy(),
        in_use(),
        healthy(),
        healthy(),
        healthy(),
    ]);

    let report = harness.run(&plan, options(5, 1));

    assert_eq!(report.runs, 1, "the interrupted stage is not a run");
    assert_eq!(report.passes, 1);
    assert_eq!(report.environment, 1);
    assert_eq!(report.exit_code(), 0);
    assert_eq!(harness.executor.stop_calls.len(), 1);
    assert!(
        harness.executor.started.is_empty(),
        "nothing is left running"
    );
    assert!(harness.executor.cleanup_calls > 0);
}

#[test]
fn a_hidden_watcher_violation_ends_the_whole_night_at_once() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut harness = Harness::new(vec![
        FakeExecution {
            output: String::new(),
            exit: ExitStatus::success(0),
            running_polls: 40,
        },
        FakeExecution::pass(""),
    ]);
    harness.guard = ScriptedGuard::with_samples(vec![healthy(), healthy(), violation()]);

    let report = harness.run(&plan, options(5, 3));

    assert_eq!(report.runs, 0);
    assert_eq!(report.environment, 1);
    assert!(matches!(
        report.stopped,
        Some(StopReason::HiddenWatcherViolation)
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert_eq!(
        harness.executor.start_priority.len(),
        1,
        "the second stage never starts"
    );
    assert!(harness.executor.started.is_empty());
}

#[test]
fn a_used_mac_pauses_the_night_and_continues_when_it_is_idle() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![FakeExecution::pass("")]);
    harness.guard = ScriptedGuard::with_samples(vec![
        used_mac(),
        used_mac(),
        idle_mac(),
        idle_mac(),
        idle_mac(),
    ]);
    let mut options = options(17, 1);
    options.user_idle_ms = 60_000;

    let report = harness.run(&plan, options);

    assert_eq!(report.runs, 1);
    assert_eq!(report.passes, 1);
    assert_eq!(report.environment, 0);
    assert!(
        harness.clock.now_ms >= 2_000,
        "the night slept through the used window, now={}",
        harness.clock.now_ms
    );
    assert_eq!(harness.executor.start_priority, vec![Priority::Background]);
}

#[test]
fn identical_failures_stop_the_night_at_the_limit() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![
        FakeExecution::fail(1),
        FakeExecution::fail(1),
        FakeExecution::fail(1),
    ]);
    let mut options = options(19, 3);
    options.max_identical_failures = 2;

    let report = harness.run(&plan, options);

    assert_eq!(report.runs, 2);
    assert_eq!(report.product_failures, 2);
    assert_eq!(report.exit_code(), EXIT_PRODUCT);
    assert_eq!(harness.executor.start_priority.len(), 2);
    match report.stopped {
        Some(StopReason::IdenticalFailures { count, class, .. }) => {
            assert_eq!(count, 2);
            assert_eq!(class, FailureClass::Product);
        }
        other => panic!("expected the identical-failure stop, got {other:?}"),
    }
}

#[test]
fn the_round_limit_completes_normally_and_the_end_time_stops_between_rounds() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);

    let mut rounds = Harness::new(vec![FakeExecution::pass(""); 2]);
    let report = rounds.run(&plan, options(23, 2));
    assert_eq!(report.runs, 2);
    assert!(report.stopped.is_none());
    assert_eq!(report.exit_code(), 0);

    let mut fast = stage("fast", Tier::Hidden, Phase::Normal, 5, 40);
    fast.timeout_ms = 100;
    let plan = hidden_plan(vec![fast]);
    let mut timed = Harness::new(vec![FakeExecution::pass("")]);
    let mut setting = options(23, 10);
    setting.max_duration_ms = 100;
    let report = timed.run(&plan, setting);
    assert_eq!(report.rounds.len(), 1);
    assert!(matches!(report.stopped, Some(StopReason::EndTime)));
    assert_eq!(report.exit_code(), 0);
}

#[test]
fn five_recent_use_stops_with_idle_starts_are_diagnosed_as_our_own_idle_clock() {
    let stages: Vec<Stage> = (0..5)
        .map(|index| {
            stage(
                &format!("idle-{index}"),
                Tier::Hidden,
                Phase::Normal,
                5,
                100,
            )
        })
        .collect();
    let plan = hidden_plan(stages);
    let mut executions = Vec::new();
    for _ in 0..5 {
        executions.push(FakeExecution {
            output: String::new(),
            exit: ExitStatus::success(0),
            running_polls: 40,
        });
    }
    let mut harness = Harness::new(executions);
    let mut samples = Vec::new();
    for _ in 0..5 {
        samples.push(idle_mac());
        samples.push(idle_mac());
        samples.push(used_mac());
    }
    harness.guard = ScriptedGuard::with_samples(samples);
    let mut options = options(71, 1);
    options.user_idle_ms = 60_000;

    let report = harness.run(&plan, options);

    assert_eq!(report.runs, 0);
    assert_eq!(report.environment, 5);
    assert!(
        matches!(report.stopped, Some(StopReason::IdleClockReset)),
        "stopped: {:?}",
        report.stopped
    );
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert_eq!(harness.executor.start_priority.len(), 5);
}

#[test]
fn a_stage_that_cannot_finish_by_the_end_time_is_not_started() {
    let mut slow = stage("slow", Tier::Hidden, Phase::Normal, 5, 5_000);
    slow.timeout_ms = 300_000;
    let plan = hidden_plan(vec![slow]);
    let mut harness = Harness::new(vec![FakeExecution::pass("")]);
    let mut setting = options(67, 10);
    setting.max_duration_ms = 60_000;

    let report = harness.run(&plan, setting);

    assert_eq!(report.runs, 0);
    assert!(
        harness.executor.start_priority.is_empty(),
        "the long stage never starts"
    );
    assert!(matches!(report.stopped, Some(StopReason::EndTime)));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
}

#[test]
fn low_disk_low_battery_and_unreadable_limits_stop_before_a_stage() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);

    let mut disk = Harness::new(Vec::new());
    disk.limits.free_bytes = 10;
    let mut setting = options(29, 1);
    setting.min_free_bytes = 1_000;
    let report = disk.run(&plan, setting);
    assert!(matches!(report.stopped, Some(StopReason::LowDisk { .. })));
    assert_eq!(report.rounds.len(), 0);
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert!(disk.executor.start_priority.is_empty());

    let mut battery = Harness::new(Vec::new());
    battery.limits.battery = Some(BatteryState::OnBattery { percent: 10 });
    let mut setting = options(31, 1);
    setting.min_battery_percent = 20;
    let report = battery.run(&plan, setting);
    assert!(matches!(
        report.stopped,
        Some(StopReason::LowBattery { percent: 10, .. })
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);

    let mut unreadable = Harness::new(Vec::new());
    unreadable.limits.disk_error = Some("df failed".to_owned());
    let report = unreadable.run(&plan, options(37, 1));
    assert!(matches!(
        report.stopped,
        Some(StopReason::LimitsUnreadable { .. })
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
}

#[test]
fn a_preflight_environment_stops_before_any_stage_and_is_never_a_pass() {
    let check = PreflightCheck {
        id: "preflight.env.visible".to_owned(),
        description: "refuse a leaked visible-mode variable".to_owned(),
        failure: PreflightFailure::Environment,
        spec: PreflightSpec::EnvUnset {
            name: "GLANCE_SETTINGS_VISIBLE".to_owned(),
        },
    };
    let table = StageTable {
        preflight: vec![check],
        stages: vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)],
        deferred: Vec::new(),
    };
    let plan = cell(plan_nightly(&table, &host(HostOs::MacOs)));
    let mut harness = Harness::new(vec![FakeExecution::pass("")]);
    harness.executor = FakeExecutor::default().with_preflight(
        "preflight.env.visible",
        glance_gate::preflight::PreflightResult::failed("GLANCE_SETTINGS_VISIBLE set"),
    );

    let report = harness.run(&plan, options(41, 1));

    assert!(matches!(report.stopped, Some(StopReason::Preflight { .. })));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert_eq!(report.runs, 0);
    assert!(report.preflight.len() == 1);
    assert!(!report.preflight[0].verdict.is_pass());
    assert!(harness.executor.start_priority.is_empty());
}

#[test]
fn a_harness_preflight_failure_keeps_the_harness_class() {
    let check = PreflightCheck {
        id: "preflight.build.ctl".to_owned(),
        description: "build the virtual-session control tool".to_owned(),
        failure: PreflightFailure::Harness,
        spec: PreflightSpec::EnvUnset {
            name: "GLANCE_TEST".to_owned(),
        },
    };
    let table = StageTable {
        preflight: vec![check],
        stages: vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)],
        deferred: Vec::new(),
    };
    let plan = cell(plan_nightly(&table, &host(HostOs::MacOs)));
    let mut harness = Harness::new(Vec::new());
    harness.executor = FakeExecutor::default().with_preflight(
        "preflight.build.ctl",
        glance_gate::preflight::PreflightResult::failed("build failed"),
    );

    let report = harness.run(&plan, options(62, 1));

    assert!(matches!(
        report.stopped,
        Some(StopReason::Preflight {
            verdict: glance_gate::verdict::Verdict::Fail {
                class: FailureClass::Harness,
                ..
            },
            ..
        })
    ));
    assert_eq!(report.exit_code(), glance_gate::verdict::EXIT_HARNESS);
    assert_eq!(report.runs, 0);
}

#[test]
fn environment_results_are_not_runs_and_do_not_change_the_bound() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![
        FakeExecution::pass(""),
        FakeExecution {
            output: String::new(),
            exit: ExitStatus::success(0),
            running_polls: 40,
        },
    ]);
    harness.guard = ScriptedGuard::with_samples(vec![
        healthy(),
        healthy(),
        healthy(),
        healthy(),
        healthy(),
        in_use(),
    ]);

    let report = harness.run(&plan, options(43, 2));

    assert_eq!(report.runs, 1);
    assert_eq!(report.passes, 1);
    assert_eq!(report.environment, 1);
    assert_eq!(report.bounds.overall.runs, 1);
    assert_eq!(report.bounds.overall.failures, 0);
    let expected = glance_gate::nightly::upper_95(1, 0).expect("one run");
    assert!((report.bounds.overall.upper_95.expect("bound") - expected).abs() < 1e-12);
}

#[test]
fn the_report_gives_per_stage_and_overall_exact_bounds() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![FakeExecution::pass(""), FakeExecution::fail(1)]);

    let report = harness.run(&plan, options(47, 2));

    assert_eq!(report.bounds.overall.runs, 2);
    assert_eq!(report.bounds.overall.failures, 1);
    let expected = glance_gate::nightly::upper_95(2, 1).expect("two runs");
    assert!((report.bounds.overall.upper_95.expect("overall bound") - expected).abs() < 1e-12);
    let stage_bound = report.bounds.per_stage.get("a").expect("stage bound");
    assert_eq!(*stage_bound, report.bounds.overall);
}

#[test]
fn a_sigint_stops_cleanly_with_a_partial_report() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut harness = Harness::new(vec![FakeExecution::pass(""), FakeExecution::pass("")]);
    harness.executor.interrupt_after_calls = 5;
    harness.executor.interrupt_once = Some(Interrupt::new(libc::SIGINT));

    let report = harness.run(&plan, options(53, 1));

    assert_eq!(report.runs, 1, "the first stage is in the partial report");
    assert_eq!(report.passes, 1);
    assert!(matches!(
        report.stopped,
        Some(StopReason::Interrupted { .. })
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert!(
        harness.executor.started.is_empty(),
        "nothing is left running"
    );
    assert!(harness.executor.cleanup_calls > 0);
    assert!(matches!(
        harness.journal.nightly.last(),
        Some(glance_gate::nightly::NightlyEvent::Finished { .. })
    ));
}

#[test]
fn a_signal_stops_a_night_that_is_paused_for_a_call() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(Vec::new());
    harness.guard = ScriptedGuard::with_samples(vec![in_use()]);
    harness.executor.interrupt_after_calls = 1;
    harness.executor.interrupt_once = Some(Interrupt::new(libc::SIGTERM));
    let mut options = options(61, 1);
    options.user_idle_ms = 60_000;

    let report = harness.run(&plan, options);

    assert_eq!(report.runs, 0);
    assert!(matches!(
        report.stopped,
        Some(StopReason::Interrupted { .. })
    ));
    assert_eq!(report.exit_code(), EXIT_ENVIRONMENT);
    assert!(harness.executor.start_priority.is_empty());
    assert!(harness.executor.cleanup_calls > 0);
}

#[test]
fn evidence_is_size_bounded_per_file_and_for_the_night() {
    let directory =
        std::env::temp_dir().join(format!("glance-nightly-evidence-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&directory));
    let mut sink = DirectoryEvidence::new(directory.clone(), 100, 150);
    let first = sink.write("a.txt", &"x".repeat(200)).expect("first file");
    assert_eq!(std::fs::metadata(&first).expect("metadata").len(), 100);
    let second = sink.write("b.txt", &"y".repeat(200)).expect("second file");
    assert_eq!(std::fs::metadata(&second).expect("metadata").len(), 50);
    let third = sink.write("c.txt", "z").expect("third file");
    assert_eq!(third, "(not written: evidence budget exhausted)");
    drop(std::fs::remove_dir_all(&directory));
}

#[test]
fn a_failure_gets_an_evidence_file_from_the_real_sink() {
    let directory =
        std::env::temp_dir().join(format!("glance-nightly-failure-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&directory));
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut harness = Harness::new(vec![FakeExecution::fail(1)]);
    harness.evidence = Box::new(DirectoryEvidence::new(directory.clone(), 400, 400));

    let report = harness.run(&plan, options(59, 1));

    let failed = report
        .results
        .iter()
        .find(|run| run.class().is_some())
        .expect("failure");
    let path = failed.evidence.as_deref().expect("evidence path");
    let metadata = std::fs::metadata(path).expect("evidence file");
    assert!(metadata.len() <= 400);
    assert!(path.starts_with(directory.to_string_lossy().as_ref()));
    drop(std::fs::remove_dir_all(&directory));
}

#[test]
fn battery_and_df_parsers_are_total_and_refuse_unreadable_values() {
    assert_eq!(
        glance_gate::nightly::parse_battery("Now drawing from 'AC Power'"),
        BatteryState::OnAc
    );
    assert_eq!(
        glance_gate::nightly::parse_battery(
            "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=123)\t85%; discharging; 4:12 remaining present: true"
        ),
        BatteryState::OnBattery { percent: 85 }
    );
    assert_eq!(
        glance_gate::nightly::parse_battery("garbage"),
        BatteryState::Unknown
    );
    assert_eq!(
        glance_gate::nightly::parse_df_free_bytes(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk1 1000 200 800 20% /"
        )
        .expect("df"),
        800 * 1024
    );
    assert!(glance_gate::nightly::parse_df_free_bytes("Filesystem\n").is_err());
}
