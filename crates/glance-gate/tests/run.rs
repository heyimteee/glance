mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::clock::SystemClock;
use glance_gate::executor::ExitStatus;
use glance_gate::guard::{DeviceUse, GuardSnapshot};
use glance_gate::journal::{JournalEvent, VecJournal};
use glance_gate::plan::{AwayApproval, DeferredStage, HostOs, Mode, Request, StageTable, plan};
use glance_gate::preflight::{PreflightFailure, PreflightSpec};
use glance_gate::process::ProcessExecutor;
use glance_gate::run::run;
use glance_gate::stage::{Action, CommandSpec, Phase, Tier};
use glance_gate::verdict::{
    EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PRODUCT, FailureClass, StageOutcome, Verdict,
};

use support::{
    FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, VirtualClock, healthy, host,
    host_with, scenario_stage, stage, swift_pretty,
};

fn hidden_plan(stages: Vec<glance_gate::stage::Stage>) -> glance_gate::plan::Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request::hidden("run"),
        &host(HostOs::MacOs),
    )
    .expect("plan")
}

fn visible_plan(stages: Vec<glance_gate::stage::Stage>) -> glance_gate::plan::Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Visible,
            approval: Some(AwayApproval::new("approved-2026-12-08").expect("approval")),
            run_id: "away".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("plan")
}

#[test]
fn a_passing_plan_runs_every_stage_and_records_inputs_and_cleanup() {
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::pass(""));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let plan = hidden_plan(vec![
        stage("first", Tier::Hidden, Phase::Normal, 5, 100),
        stage("second", Tier::Hidden, Phase::Normal, 4, 100),
    ]);

    let report = run(&plan, &mut executor, &mut clock, &mut guard, &mut journal);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.stages.len(), 2);
    assert!(
        report
            .stages
            .iter()
            .all(|stage| stage.status == StageOutcome::Pass)
    );
    assert_eq!(executor.cleanup_calls, 1);
    assert_eq!(
        journal.events.first().map(JournalEvent::schema),
        Some(glance_gate::journal::JOURNAL_SCHEMA_VERSION)
    );
    assert!(matches!(
        journal.events.first(),
        Some(JournalEvent::RunStarted { .. })
    ));
    assert!(matches!(
        journal.events.last(),
        Some(JournalEvent::RunFinished { .. })
    ));
    let finished_inputs: Vec<_> = journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageFinished { inputs, .. } => Some(inputs.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(finished_inputs.len(), 2);
    assert!(finished_inputs.iter().all(|inputs| !inputs.is_empty()));
    assert_eq!(
        finished_inputs[0][0].key, "test",
        "the resolved input value is recorded before the stage result"
    );
}

#[test]
fn stops_at_the_first_product_failure_and_does_not_run_later_stages() {
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::fail(5));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let plan = hidden_plan(vec![
        stage("first", Tier::Hidden, Phase::Normal, 5, 100),
        stage("second", Tier::Hidden, Phase::Normal, 4, 100),
        stage("third", Tier::Hidden, Phase::Normal, 3, 100),
    ]);

    let report = run(&plan, &mut executor, &mut clock, &mut guard, &mut journal);

    assert_eq!(report.exit_code, EXIT_PRODUCT);
    assert_eq!(report.verdict.class_name(), "product");
    assert_eq!(report.stages.len(), 2);
    assert_eq!(report.stages[1].stage_id, "second");
    assert_eq!(executor.start_priority.len(), 2);
}

#[test]
fn a_harness_stage_failure_gets_the_harness_exit_code() {
    let mut first = stage("tool-check", Tier::Hidden, Phase::Normal, 5, 100);
    first.failure_class = FailureClass::Harness;
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(3));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();

    let report = run(
        &hidden_plan(vec![first]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
    assert_eq!(report.verdict.class_name(), "harness");
}

#[test]
fn an_environment_preflight_is_never_a_pass_and_uses_its_own_exit_code() {
    let check = glance_gate::preflight::PreflightCheck {
        id: "preflight.env.visible".to_owned(),
        description: "refuse visible mode".to_owned(),
        failure: PreflightFailure::Environment,
        spec: PreflightSpec::EnvUnset {
            name: "GLANCE_SETTINGS_VISIBLE".to_owned(),
        },
    };
    let plan = plan(
        &StageTable {
            preflight: vec![check],
            stages: vec![stage("never", Tier::Hidden, Phase::Normal, 5, 100)],
            deferred: Vec::new(),
        },
        &Request::hidden("env"),
        &host(HostOs::MacOs),
    )
    .expect("plan");
    let mut executor = FakeExecutor::default().with_preflight(
        "preflight.env.visible",
        glance_gate::preflight::PreflightResult::failed("GLANCE_SETTINGS_VISIBLE set"),
    );
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();

    let report = run(&plan, &mut executor, &mut clock, &mut guard, &mut journal);

    assert!(!report.verdict.is_pass());
    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert!(report.stages.is_empty());
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_discord_process_blocks_a_visible_stage_before_it_starts() {
    let mut snapshot = healthy();
    snapshot.discord_process = Some(4242);
    let mut executor = FakeExecutor::default();
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::with_samples(vec![snapshot]);
    let mut journal = RecordingJournal::default();

    let report = run(
        &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(executor.cleanup_calls, 1);
    assert!(report.stages[0].status.clone().eq(&StageOutcome::Fail {
        verdict: report.verdict.clone()
    }));
}

#[test]
fn microphone_and_camera_each_block_a_visible_stage() {
    for snapshot in [
        GuardSnapshot {
            microphone: DeviceUse::InUse,
            ..healthy()
        },
        GuardSnapshot {
            microphone: DeviceUse::Unknown,
            ..healthy()
        },
        GuardSnapshot {
            camera: DeviceUse::InUse,
            ..healthy()
        },
        GuardSnapshot {
            camera: DeviceUse::Unknown,
            ..healthy()
        },
    ] {
        let mut executor = FakeExecutor::default();
        let mut clock = VirtualClock::default();
        let mut guard = ScriptedGuard::with_samples(vec![snapshot]);
        let mut journal = RecordingJournal::default();
        let report = run(
            &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
        );
        assert!(report.verdict.is_environment());
        assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
        assert_eq!(executor.start_priority.len(), 0);
    }
}

#[test]
fn screen_lock_and_real_input_each_block_a_visible_stage() {
    for snapshot in [
        GuardSnapshot {
            screen_locked: true,
            ..healthy()
        },
        GuardSnapshot {
            real_input_since_last: true,
            ..healthy()
        },
    ] {
        let mut executor = FakeExecutor::default();
        let mut clock = VirtualClock::default();
        let mut guard = ScriptedGuard::with_samples(vec![snapshot]);
        let mut journal = RecordingJournal::default();
        let report = run(
            &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
        );
        assert!(report.verdict.is_environment());
        assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
        assert_eq!(executor.start_priority.len(), 0);
    }
}

#[test]
fn a_guard_read_error_is_an_environment_failure_not_a_pass() {
    let mut guard = ScriptedGuard::healthy();
    guard.error = Some(glance_gate::guard::GuardError::new("ioreg unavailable"));
    let mut executor = FakeExecutor::default();
    let mut journal = RecordingJournal::default();
    let report = run(
        &hidden_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut journal,
    );
    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_call_starting_mid_run_stops_only_the_stage_the_runner_started() {
    let mut during = healthy();
    during.microphone = DeviceUse::InUse;
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 100,
    });
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::with_samples(vec![healthy(), healthy(), during]);
    let mut journal = RecordingJournal::default();

    let report = run(
        &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.stop_calls.len(), 1);
    let (handle, mode) = executor.stop_calls[0];
    assert_eq!(handle.pid, 100);
    assert_eq!(mode, glance_gate::executor::StopMode::ProcessGroup);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_hidden_stage_runs_during_a_call_with_background_priority() {
    let mut snapshot = healthy();
    snapshot.microphone = DeviceUse::InUse;
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::with_samples(vec![snapshot]);
    let mut journal = RecordingJournal::default();

    let report = run(
        &hidden_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        executor.start_priority,
        vec![glance_gate::executor::Priority::Background]
    );
}

#[test]
fn a_deferred_stage_is_journaled_and_never_run() {
    let deferred_stage = stage("memory", Tier::Hidden, Phase::Evidence, 1, 100);
    let table = StageTable {
        preflight: Vec::new(),
        stages: vec![stage("run", Tier::Hidden, Phase::Normal, 5, 100)],
        deferred: vec![DeferredStage {
            stage: deferred_stage,
            reason: "no memory-only entry point".to_owned(),
            change: "add one".to_owned(),
            after: None,
        }],
    };
    let plan = plan(&table, &Request::hidden("deferred"), &host(HostOs::MacOs)).expect("plan");
    let mut journal = VecJournal::default();
    let report = run(
        &plan,
        &mut FakeExecutor::default().with_execution(FakeExecution::pass("")),
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert_eq!(report.verdict, Verdict::pass());
    let deferred = journal
        .events
        .iter()
        .find_map(|event| match event {
            JournalEvent::RunStarted { deferred, .. } => Some(deferred),
            _ => None,
        })
        .expect("run started");
    assert_eq!(deferred.len(), 1);
    assert_eq!(deferred[0].stage.id, "memory");
    assert_eq!(deferred[0].reason, "no memory-only entry point");
    assert!(report.stages.iter().all(|stage| stage.stage_id != "memory"));
}

#[test]
fn the_hidden_watcher_must_be_healthy_for_any_stage() {
    let mut snapshot = healthy();
    snapshot.hidden_watcher = glance_gate::guard::WatcherHealth::Violation;
    let mut executor = FakeExecutor::default();
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::with_samples(vec![snapshot]);
    let mut journal = RecordingJournal::default();

    let report = run(
        &hidden_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_timeout_stops_the_exact_started_process_and_is_a_harness_failure() {
    let mut slow = stage("slow", Tier::Hidden, Phase::Normal, 5, 100);
    slow.timeout_ms = 10;
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 100,
    });
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();

    let report = run(
        &hidden_plan(vec![slow]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
    assert_eq!(executor.stop_calls.len(), 1);
    assert_eq!(executor.stop_calls[0].0.pid, 100);
    assert_eq!(
        executor.stop_calls[0].1,
        glance_gate::executor::StopMode::ProcessGroup
    );
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_missing_optional_program_is_skipped_and_the_next_stage_still_runs() {
    let mut optional = stage("optional", Tier::Hidden, Phase::Normal, 5, 100);
    optional.optional = true;
    let mut executor = FakeExecutor {
        fail_start_once: Some(glance_gate::executor::ExecutorError::missing_program(
            "focus probe absent",
        )),
        ..FakeExecutor::default()
    };
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();

    let report = run(
        &hidden_plan(vec![
            optional,
            stage("after", Tier::Hidden, Phase::Normal, 4, 100),
        ]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(report.stages.len(), 2);
    assert!(matches!(
        report.stages[0].status,
        StageOutcome::Skipped { .. }
    ));
    assert_eq!(report.stages[1].status, StageOutcome::Pass);
}

#[test]
fn cleanup_runs_on_pass_product_environment_and_guard_block_paths() {
    // Pass.
    let mut pass_executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let report = run(
        &hidden_plan(vec![stage("pass", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut pass_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(pass_executor.cleanup_calls, 1);

    // Product failure.
    let mut fail_executor = FakeExecutor::default().with_execution(FakeExecution::fail(9));
    let report = run(
        &hidden_plan(vec![stage("fail", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut fail_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.exit_code, EXIT_PRODUCT);
    assert_eq!(fail_executor.cleanup_calls, 1);

    // Environment refusal.
    let mut env_executor = FakeExecutor::default();
    let report = run(
        &hidden_plan(vec![stage("env", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut env_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![GuardSnapshot {
            hidden_watcher: glance_gate::guard::WatcherHealth::Violation,
            ..healthy()
        }]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(env_executor.cleanup_calls, 1);

    // Guard block on the current stage.
    let mut block_executor = FakeExecutor::default();
    let report = run(
        &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
        &mut block_executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![GuardSnapshot {
            discord_process: Some(1),
            ..healthy()
        }]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(block_executor.cleanup_calls, 1);
}

#[test]
fn typed_canary_checks_fail_exactly_as_named_and_otherwise_pass() {
    let output = support::write_scenario_output(
        &[
            ("routed_click_changes_toggle", false),
            ("shelf_cmd_v_stages_private_item", true),
        ],
        false,
    );
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Pre076,
        "reg076",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec!["routed_click_changes_toggle".to_owned()],
        },
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(report.stages[0].checks.len(), 2);
    assert!(!report.stages[0].checks[0].ok);
}

#[test]
fn a_canary_whose_named_check_passes_is_a_harness_failure() {
    let output = support::write_scenario_output(
        &[
            ("routed_click_changes_toggle", true),
            ("shelf_cmd_v_stages_private_item", true),
        ],
        false,
    );
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Pre076,
        "reg076",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec!["routed_click_changes_toggle".to_owned()],
        },
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
    assert_eq!(report.verdict.class_name(), "harness");
}

#[test]
fn a_canary_with_an_unexpected_failing_check_is_a_harness_failure() {
    let output = support::write_scenario_output(
        &[
            ("routed_click_changes_toggle", false),
            ("settings_still_open", false),
        ],
        false,
    );
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Pre076,
        "reg076",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec!["routed_click_changes_toggle".to_owned()],
        },
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
}

#[test]
fn unparsable_scenario_output_is_a_harness_failure_not_a_product_failure() {
    let mut executor =
        FakeExecutor::default().with_execution(FakeExecution::pass("not typed output"));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "scenario",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        glance_gate::stage::ScenarioExpectation::Pass,
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
}

#[test]
fn a_fixed_scenario_with_a_failing_product_check_is_a_product_failure() {
    let output = support::write_scenario_output(&[("hover_expands_notch", false)], false);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "scenario",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        glance_gate::stage::ScenarioExpectation::Pass,
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_PRODUCT);
}

#[test]
fn a_fixed_scenario_with_a_failing_harness_check_is_a_harness_failure() {
    let output = support::write_scenario_output(&[("declared_paths_exercised", false)], false);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let mut clock = VirtualClock::default();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "scenario",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        glance_gate::stage::ScenarioExpectation::Pass,
    );

    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
    );

    assert_eq!(report.exit_code, EXIT_HARNESS);
}

#[test]
fn journal_records_one_finished_event_per_attempted_stage_before_the_run_finishes() {
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::fail(1));
    let mut journal = VecJournal::default();
    let report = run(
        &hidden_plan(vec![
            stage("first", Tier::Hidden, Phase::Normal, 5, 100),
            stage("second", Tier::Hidden, Phase::Normal, 4, 100),
            stage("third", Tier::Hidden, Phase::Normal, 3, 100),
        ]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert_eq!(report.stages.len(), 2);
    let finished: Vec<&str> = journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageFinished { stage_id, .. } => Some(stage_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(finished, vec!["first", "second"]);
    assert!(matches!(
        journal.events.last(),
        Some(JournalEvent::RunFinished { .. })
    ));
}

#[test]
fn a_hand_built_plan_cannot_start_an_unapproved_visible_stage() {
    let mut plan = visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    plan.away_approved = false;
    let mut executor = FakeExecutor::default();
    let mut journal = RecordingJournal::default();
    let report = run(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_visible_stage_samples_the_guard_once_per_second_not_every_poll() {
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 70,
    });
    let mut guard = ScriptedGuard::healthy();
    let report = run(
        &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        guard.requested,
        vec![
            glance_gate::guard::GuardSample::VisibleStart,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
            glance_gate::guard::GuardSample::Visible,
        ]
    );
}

#[test]
fn a_hidden_stage_samples_only_the_watcher_between_start_and_end() {
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 70,
    });
    let mut guard = ScriptedGuard::healthy();
    let report = run(
        &hidden_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        guard.requested,
        vec![
            glance_gate::guard::GuardSample::HiddenStart,
            glance_gate::guard::GuardSample::HiddenStart,
            glance_gate::guard::GuardSample::HiddenWatch,
            glance_gate::guard::GuardSample::HiddenWatch,
            glance_gate::guard::GuardSample::HiddenWatch,
            glance_gate::guard::GuardSample::HiddenWatch,
            glance_gate::guard::GuardSample::HiddenStart,
            glance_gate::guard::GuardSample::HiddenWatch,
            glance_gate::guard::GuardSample::HiddenEnd,
        ]
    );
}

fn hid_snapshot(idle: u64) -> GuardSnapshot {
    GuardSnapshot {
        hid_idle: Some(idle),
        ..healthy()
    }
}

fn user_safety_output(check: &str, extra: &[(&str, bool)]) -> String {
    user_safety_output_with(check, extra, "detector")
}

fn user_safety_output_with(check: &str, extra: &[(&str, bool)], source: &str) -> String {
    let mut checks: Vec<serde_json::Value> = extra
        .iter()
        .map(|(id, ok)| {
            serde_json::json!({
                "id": id,
                "ok": ok,
                "detail": {},
            })
        })
        .collect();
    checks.push(serde_json::json!({
        "id": check,
        "ok": false,
        "detail": {"attribution": "user", "real_events": 2, "hid_idle": 1.5,
                   "user_input_source": source}
    }));
    let fail = checks.iter().filter(|check| check["ok"] == false).count();
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": fail == 0,
        "scenario": "fixture",
        "pass": checks.len() - fail,
        "fail": fail,
        "checks": checks
    }))
    .expect("fixture JSON")
}

fn scenario_pass_output() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": true,
        "scenario": "fixture",
        "pass": 1,
        "fail": 0,
        "checks": [{"id": "fixture", "ok": true, "detail": {}}]
    }))
    .expect("fixture JSON")
}

const CANARY_TARGET: &str = "hover_opens_with_settings_behind_another_app";

/// The exact two-document stdout of `vsession-scenario reg027 --expect-fail=<target>` on a
/// mismatch: the full summary (with its typed checks) followed by the mismatch object, which
/// has no `checks`. Rendered the way Swift's `JSONSerialization` prints it.
fn canary_expect_fail_output(target_ok: bool, safety_attribution: &str) -> String {
    let checks = serde_json::json!([
        {
            "id": CANARY_TARGET,
            "ok": target_ok,
            "detail": {}
        },
        {
            "id": "real_cursor_unchanged",
            "ok": false,
            "detail": {
                "attribution": safety_attribution,
                "before": [10, 20],
                "after": [11, 21],
                "hid_idle": 1.5,
                "real_events": 2,
                "user_input_source": "detector"
            }
        }
    ]);
    let all_checks = checks.as_array().expect("checks array");
    let failed: Vec<String> = all_checks
        .iter()
        .filter(|check| check["ok"] == false)
        .map(|check| check["id"].as_str().expect("id").to_owned())
        .collect();
    let targets = vec![CANARY_TARGET.to_owned()];
    let missing: Vec<String> = targets
        .iter()
        .filter(|target| !failed.contains(target))
        .cloned()
        .collect();
    let unexpected: Vec<String> = failed
        .iter()
        .filter(|check| !targets.contains(check))
        .cloned()
        .collect();
    let pass = all_checks.len() - failed.len();
    let summary = swift_pretty(&serde_json::json!({
        "ok": failed.is_empty(),
        "scenario": "reg027",
        "session": "/Users/test/Library/Caches/glance-vsession/reg027",
        "pid": 4321,
        "pass": pass,
        "fail": failed.len(),
        "checks": checks,
        "setup_direct": []
    }));
    let mismatch = swift_pretty(&serde_json::json!({
        "ok": false,
        "error": "expect-fail mismatch",
        "targets": targets,
        "failed": failed,
        "missing": missing,
        "unexpected": unexpected,
        "session": "/Users/test/Library/Caches/glance-vsession/reg027"
    }));
    format!("{summary}\n{mismatch}")
}

fn canary_mismatch_only() -> String {
    let output = canary_expect_fail_output(false, "user");
    output
        .split_once("\n{\n")
        .map(|(_summary, mismatch)| format!("{{\n{mismatch}"))
        .expect("two documents")
}

fn canary_clean_output() -> String {
    swift_pretty(&serde_json::json!({
        "ok": false,
        "scenario": "reg027",
        "session": "/Users/test/Library/Caches/glance-vsession/reg027",
        "pid": 4321,
        "pass": 3,
        "fail": 1,
        "checks": [{
            "id": CANARY_TARGET,
            "ok": false,
            "detail": {}
        }],
        "setup_direct": []
    }))
}

fn canary_mismatch_execution(output: String) -> FakeExecution {
    // `vsession-scenario` exits 2 after printing the mismatch document.
    FakeExecution {
        output,
        exit: ExitStatus::success(2),
        running_polls: 0,
    }
}

#[test]
fn user_caused_safety_failure_is_invalid_and_retried_to_a_valid_pass() {
    for check in ["real_cursor_unchanged", "front_app_unchanged"] {
        let mut executor = FakeExecutor::default()
            .with_execution(FakeExecution::pass(user_safety_output(check, &[])))
            .with_execution(FakeExecution::pass(scenario_pass_output()));
        let mut journal = RecordingJournal::default();
        let stage = scenario_stage(
            "scenario",
            glance_gate::stage::AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        );
        let report = run(
            &hidden_plan(vec![stage]),
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut journal,
        );
        assert!(report.verdict.is_pass(), "{check}: {:?}", report.verdict);
        assert_eq!(executor.commands.len(), 2, "{check}");
        assert_eq!(report.stages[0].attempts.len(), 2, "{check}");
        assert!(matches!(
            report.stages[0].attempts[0].outcome,
            StageOutcome::Invalid { .. }
        ));
        let note = report.stages[0].note.as_deref().unwrap_or_default();
        assert!(
            note.contains("warp"),
            "{check}: the record must say warps that post no event are invisible: {note:?}"
        );
        assert!(
            journal
                .events
                .iter()
                .any(|event| matches!(event, JournalEvent::StageAttempt { attempt: 1, .. }))
        );
    }
}

#[test]
fn a_user_failure_attributed_by_the_dylib_is_not_retried() {
    // HIDIdleTime is reset by our own synthetic events, so the dylib fallback is not proof of
    // hardware input. Only the listen-only detector may excuse a failure.
    let output = user_safety_output_with("real_cursor_unchanged", &[], "dylib");
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output))
        .with_execution(FakeExecution::pass(scenario_pass_output()));
    let report = run(
        &hidden_plan(vec![scenario_stage(
            "scenario",
            glance_gate::stage::AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        )]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a dylib attribution is not positive proof of user input"
    );
}

#[test]
fn a_user_safety_failure_with_a_dead_detector_is_not_retried() {
    // A detector that died cannot vouch for a missing event. The failure counts as a harness
    // failure; the stage is never repeated as an invalid user attempt.
    for check in ["real_cursor_unchanged", "front_app_unchanged"] {
        let output = user_safety_output(check, &[]);
        let mut executor = FakeExecutor::default()
            .with_execution(FakeExecution::pass(output))
            .with_execution(FakeExecution::pass(scenario_pass_output()));
        let report = run(
            &hidden_plan(vec![scenario_stage(
                "scenario",
                glance_gate::stage::AppRole::Fixed,
                "hidden-flow",
                glance_gate::stage::ScenarioExpectation::Pass,
            )]),
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy().with_dead_detector(),
            &mut RecordingJournal::default(),
        );
        assert!(!report.verdict.is_pass(), "{check}: {:?}", report.verdict);
        assert_eq!(
            executor.commands.len(),
            1,
            "{check}: a dead detector cannot buy a retry"
        );
        assert!(matches!(report.stages[0].status, StageOutcome::Fail { .. }));
        assert!(
            report.stages[0]
                .attempts
                .iter()
                .all(|attempt| !matches!(attempt.outcome, StageOutcome::Invalid { .. })),
            "{check}: no attempt may be recorded as an excused user disturbance"
        );
    }
}

#[test]
fn a_soak_that_replaced_a_disturbed_run_with_a_dead_detector_is_not_proven() {
    let mut soak = stage("soak", Tier::Hidden, Phase::Normal, 5, 100);
    soak.group = glance_gate::stage::StageGroup::Soak;
    let output =
        "SOAK runs=1 fresh_matrices=0 chained=1 checks=40 flake_runs=0 invalid_user_runs=1\n";
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let report = run(
        &hidden_plan(vec![soak]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy().with_dead_detector(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert!(
        report.verdict.is_environment(),
        "a dead detector leaves the soak unproven, not product-failed: {:?}",
        report.verdict
    );
    assert!(
        report.stages[0]
            .checks
            .iter()
            .any(|check| check.id == "soak.invalid-user-runs"),
        "{:?}",
        report.stages[0].checks
    );
}

#[test]
fn a_soak_that_replaced_a_disturbed_run_with_a_live_detector_is_proven() {
    let mut soak = stage("soak", Tier::Hidden, Phase::Normal, 5, 100);
    soak.group = glance_gate::stage::StageGroup::Soak;
    let output =
        "SOAK runs=1 fresh_matrices=0 chained=1 checks=40 flake_runs=0 invalid_user_runs=1\n";
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(output));
    let report = run(
        &hidden_plan(vec![soak]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_pass(), "{:?}", report.verdict);
}

#[test]
fn a_user_move_found_by_the_detector_but_attributed_to_harness_is_not_retried() {
    // The user moved and an untagged harness event was also seen. The harness move wins.
    let output = serde_json::to_string_pretty(&serde_json::json!({
        "ok": false,
        "scenario": "fixture",
        "pass": 1,
        "fail": 1,
        "checks": [
            {
                "id": "real_cursor_unchanged",
                "ok": false,
                "detail": {"attribution": "harness", "real_events": 3,
                           "user_input_source": "detector"}
            },
            {
                "id": "user_activity_attributed",
                "ok": true,
                "detail": {"kind": "real_cursor", "real_events": 3}
            }
        ]
    }))
    .expect("fixture JSON");
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output))
        .with_execution(FakeExecution::pass(scenario_pass_output()));
    let report = run(
        &hidden_plan(vec![scenario_stage(
            "scenario",
            glance_gate::stage::AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        )]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a harness-attributed move must never be excused by a simultaneous user move"
    );
}

#[test]
fn three_user_caused_invalid_attempts_are_environment_with_a_time_estimate() {
    let output = user_safety_output("real_cursor_unchanged", &[]);
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output.clone()))
        .with_execution(FakeExecution::pass(output.clone()))
        .with_execution(FakeExecution::pass(output));
    let mut journal = RecordingJournal::default();
    let stage = scenario_stage(
        "scenario",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        glance_gate::stage::ScenarioExpectation::Pass,
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert!(report.verdict.is_environment(), "{:?}", report.verdict);
    let reason = match &report.verdict {
        Verdict::Environment { reason } => reason,
        other => panic!("{other:?}"),
    };
    assert!(reason.contains("leave the mouse alone"), "{reason}");
    assert!(reason.contains("minute"), "{reason}");
    assert_eq!(executor.commands.len(), 3);
    assert_eq!(report.stages[0].attempts.len(), 3);
}

#[test]
fn a_canary_expected_failure_plus_user_safety_failure_is_invalid_then_valid() {
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(user_safety_output(
            "real_cursor_unchanged",
            &[("hover_opens_with_settings_behind_another_app", false)],
        )))
        .with_execution(FakeExecution::pass(
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": false,
                "scenario": "fixture",
                "pass": 0,
                "fail": 1,
                "checks": [{
                    "id": "hover_opens_with_settings_behind_another_app",
                    "ok": false,
                    "detail": {}
                }]
            }))
            .expect("canary JSON"),
        ));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec!["hover_opens_with_settings_behind_another_app".to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(executor.commands.len(), 2);
    assert_eq!(report.stages[0].attempts.len(), 2);
}

#[test]
fn a_canary_expect_fail_mismatch_keeps_its_typed_checks_and_retries_a_user_move() {
    // The real tool prints the summary first and the mismatch document second. Parsing the
    // last document alone dropped every typed check, so the runner saw only a scenario error
    // and could never classify the user-disturbed attempt as invalid.
    let mut executor = FakeExecutor::default()
        .with_execution(canary_mismatch_execution(canary_expect_fail_output(
            false, "user",
        )))
        .with_execution(FakeExecution::pass(canary_clean_output()));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec![CANARY_TARGET.to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        2,
        "the user-disturbed canary retries"
    );
    assert_eq!(report.stages[0].attempts.len(), 2);
    assert!(matches!(
        report.stages[0].attempts[0].outcome,
        StageOutcome::Invalid { .. }
    ));
    assert!(
        report.stages[0]
            .checks
            .iter()
            .any(|check| check.id == CANARY_TARGET && !check.ok),
        "the final canary keeps its expected target failure"
    );
}

#[test]
fn a_canary_expect_fail_mismatch_whose_target_passed_is_not_retried() {
    // The mismatch object says the target is missing. Turning that into the summary (or
    // accepting the safety check alone) would excuse the mismatch because the user moved.
    let mut executor = FakeExecutor::default()
        .with_execution(canary_mismatch_execution(canary_expect_fail_output(
            true, "user",
        )))
        .with_execution(FakeExecution::pass(canary_clean_output()));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec![CANARY_TARGET.to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a passed canary target must never be excused by a user move"
    );
    assert!(matches!(report.stages[0].status, StageOutcome::Fail { .. }));
}

#[test]
fn a_canary_expect_fail_mismatch_attributed_to_the_harness_is_not_retried() {
    let mut executor = FakeExecutor::default()
        .with_execution(canary_mismatch_execution(canary_expect_fail_output(
            false, "harness",
        )))
        .with_execution(FakeExecution::pass(canary_clean_output()));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec![CANARY_TARGET.to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a harness attribution is not proof of user input"
    );
    assert!(matches!(report.stages[0].status, StageOutcome::Fail { .. }));
}

#[test]
fn a_canary_expect_fail_mismatch_without_a_summary_is_a_scenario_error() {
    let mut executor = FakeExecutor::default()
        .with_execution(canary_mismatch_execution(canary_mismatch_only()))
        .with_execution(FakeExecution::pass(canary_clean_output()));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec![CANARY_TARGET.to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a mismatch without a typed summary is a scenario error"
    );
    assert!(
        report.stages[0]
            .checks
            .iter()
            .any(|check| check.id == "scenario_error" && !check.ok),
        "{:?}",
        report.stages[0].checks
    );
}

#[test]
fn a_canary_target_missing_plus_a_user_safety_failure_is_not_retried() {
    // The canary mismatch is another failure. A user move must not buy the stage a retry that
    // hides the missing target.
    let output = user_safety_output_with(
        "real_cursor_unchanged",
        &[("other_check", true)],
        "detector",
    );
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output))
        .with_execution(FakeExecution::pass(scenario_pass_output()));
    let stage = scenario_stage(
        "canary",
        glance_gate::stage::AppRole::Fixed,
        "reg027",
        glance_gate::stage::ScenarioExpectation::Canary {
            must_fail: vec!["missing_target".to_owned()],
        },
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a missing canary target must count even when the user moved"
    );
}

#[test]
fn a_scenario_error_plus_a_user_safety_failure_is_not_retried() {
    // A reported scenario error is another failure; a user move must not hide it.
    let output = serde_json::to_string_pretty(&serde_json::json!({
        "ok": false,
        "scenario": "fixture",
        "pass": 0,
        "fail": 1,
        "error": "a setup step could not run",
        "checks": [{
            "id": "real_cursor_unchanged",
            "ok": false,
            "detail": {"attribution": "user", "user_input_source": "detector"}
        }]
    }))
    .expect("fixture JSON");
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output))
        .with_execution(FakeExecution::pass(scenario_pass_output()));
    let report = run(
        &hidden_plan(vec![scenario_stage(
            "scenario",
            glance_gate::stage::AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        )]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "a reported scenario error must count even when the user moved"
    );
}

#[test]
fn user_safety_failure_plus_another_failure_is_not_retried() {
    let output = user_safety_output("real_cursor_unchanged", &[("product_check", false)]);
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(output))
        .with_execution(FakeExecution::pass(scenario_pass_output()));
    let report = run(
        &hidden_plan(vec![scenario_stage(
            "scenario",
            glance_gate::stage::AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        )]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass(), "{:?}", report.verdict);
    assert_eq!(
        executor.commands.len(),
        1,
        "only user-only safety failures repeat"
    );
}

#[test]
fn safety_only_failures_without_attributed_input_are_harness() {
    let output = serde_json::to_string_pretty(&serde_json::json!({
        "ok": false,
        "scenario": "fixture",
        "pass": 0,
        "fail": 1,
        "checks": [{
            "id": "real_cursor_unchanged",
            "ok": false,
            "detail": {"attribution": "none", "real_events": 0, "hid_idle": 1.7}
        }]
    }))
    .expect("fixture JSON");
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output,
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 70,
    });
    let mut guard = ScriptedGuard::with_samples(vec![
        hid_snapshot(1_000),
        healthy(),
        healthy(),
        healthy(),
        // Idle for longer than the 3.5 s stage: nobody touched the Mac.
        hid_snapshot(60_000_000_000),
    ]);
    let stage = scenario_stage(
        "scenario",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        glance_gate::stage::ScenarioExpectation::Pass,
    );
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.exit_code, EXIT_HARNESS);
}

#[test]
fn a_running_hidden_watcher_blocks_a_visible_stage() {
    let mut snapshot = healthy();
    snapshot.hidden_watcher = glance_gate::guard::WatcherHealth::Healthy;
    let mut executor = FakeExecutor::default();
    let report = run(
        &visible_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_missing_hidden_watcher_blocks_a_hidden_stage() {
    let mut snapshot = healthy();
    snapshot.hidden_watcher = glance_gate::guard::WatcherHealth::Missing;
    let mut executor = FakeExecutor::default();
    let report = run(
        &hidden_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn an_abnormal_session_stage_runs_vsessionctl_stop_and_records_it() {
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let mut journal = VecJournal::default();
    let mut stage = stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    stage.starts_session = true;
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert_eq!(report.exit_code, EXIT_PRODUCT);
    assert_eq!(executor.session_stop_calls.len(), 1);
    assert_eq!(executor.session_stop_calls[0].args, vec!["stop".to_owned()]);
    assert!(
        report.stages[0]
            .cleanup
            .as_deref()
            .unwrap_or_default()
            .contains("vsessionctl stop")
    );
}

#[test]
fn an_interrupt_stops_the_stage_and_runs_session_cleanup() {
    let mut executor = FakeExecutor {
        interrupt_once: Some(glance_gate::executor::Interrupt::new(15)),
        interrupt_after_calls: 1,
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 70,
    });
    let mut stage = stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    stage.starts_session = true;
    let report = run(
        &hidden_plan(vec![stage]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(executor.stop_calls.len(), 1);
    assert_eq!(executor.session_stop_calls.len(), 1);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_skipped_optional_stage_has_its_own_journal_outcome() {
    let mut optional = stage("optional", Tier::Hidden, Phase::Normal, 5, 100);
    optional.optional = true;
    let mut executor = FakeExecutor {
        fail_start_once: Some(glance_gate::executor::ExecutorError::missing_program(
            "probe absent",
        )),
        ..FakeExecutor::default()
    };
    let mut journal = VecJournal::default();
    let report = run(
        &hidden_plan(vec![optional]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );
    assert_eq!(report.verdict, Verdict::pass());
    let outcome = journal
        .events
        .iter()
        .find_map(|event| match event {
            JournalEvent::StageFinished { outcome, .. } => Some(outcome),
            _ => None,
        })
        .expect("stage finished event");
    assert!(matches!(outcome, StageOutcome::Skipped { .. }));
}

#[test]
fn a_call_starting_mid_hidden_stage_is_noticed_and_the_stage_continues_low() {
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 60,
    });
    let mut discord = healthy();
    discord.discord_process = Some(4_242);
    let mut guard = ScriptedGuard::with_samples(vec![
        healthy(), // start sample
        healthy(), // 0.5 s full sample
        healthy(), // 1.0 s watch
        healthy(), // 1.5 s watch
        healthy(), // 2.0 s watch
        healthy(), // 2.5 s watch
        discord,   // 3.0 s full sample: a call started
    ]);
    let report = run(
        &hidden_plan(vec![stage("soak", Tier::Hidden, Phase::Normal, 1, 3_000)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.verdict, Verdict::pass(), "{:?}", report.verdict);
    assert!(
        guard
            .requested
            .iter()
            .filter(|sample| **sample == glance_gate::guard::GuardSample::HiddenStart)
            .count()
            >= 2,
        "a full sample ran mid-stage: {:?}",
        guard.requested
    );
    assert_eq!(
        executor.start_priority,
        vec![glance_gate::executor::Priority::Background],
        "hidden work always runs at the background priority"
    );
}

#[test]
fn a_whole_script_failure_is_never_retried_even_when_the_user_is_active() {
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution {
            output: "script failed".to_owned(),
            exit: glance_gate::executor::ExitStatus {
                code: Some(1),
                signal: None,
            },
            running_polls: 0,
        })
        .with_execution(FakeExecution::pass("should not run"));
    let report = run(
        &hidden_plan(vec![stage("script", Tier::Hidden, Phase::Normal, 5, 100)]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(!report.verdict.is_pass());
    assert_eq!(
        executor.commands.len(),
        1,
        "only scenario stages can repeat"
    );
}

#[test]
fn a_passing_soak_records_the_invalid_user_run_count() {
    let mut soak = stage("soak.chained-10", Tier::Hidden, Phase::Normal, 1, 100);
    soak.group = glance_gate::stage::StageGroup::Soak;
    soak.failure_class = FailureClass::Product;
    soak.exit_classes = vec![glance_gate::stage::ExitClass {
        code: 75,
        class: FailureClass::Environment,
    }];
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(
        "SOAK runs=10 fresh_matrices=0 chained=10 checks=100 flake_runs=0 invalid_user_runs=2\n",
    ));
    let report = run(
        &hidden_plan(vec![soak]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_pass(), "{:?}", report.verdict);
    assert!(
        report.stages[0]
            .checks
            .iter()
            .any(|check| check.id == "soak.invalid-user-runs"),
        "{:?}",
        report.stages[0].checks
    );
    assert_eq!(
        report.stages[0].note.as_deref(),
        Some(
            "soak invalid user runs: 2; cursor warps that post no event are invisible to the \
             user-input detector and are not attributed"
        )
    );
}

#[test]
fn a_soak_that_exhausts_its_invalid_user_runs_is_environment() {
    let mut soak = stage("soak.chained-10", Tier::Hidden, Phase::Normal, 1, 100);
    soak.group = glance_gate::stage::StageGroup::Soak;
    soak.failure_class = FailureClass::Product;
    soak.exit_classes = vec![glance_gate::stage::ExitClass {
        code: 75,
        class: FailureClass::Environment,
    }];
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: "SOAK ABORT: real user input disturbed 10 runs; leave the mouse alone for a minute and rerun; about 5 minutes remain\n".to_owned(),
        exit: glance_gate::executor::ExitStatus {
            code: Some(75),
            signal: None,
        },
        running_polls: 0,
    });
    let report = run(
        &hidden_plan(vec![soak]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment(), "{:?}", report.verdict);
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
}

#[test]
fn a_soak_above_the_invalid_cap_is_environment_even_with_exit_zero() {
    let mut soak = stage("soak.chained-10", Tier::Hidden, Phase::Normal, 1, 100);
    soak.group = glance_gate::stage::StageGroup::Soak;
    soak.failure_class = FailureClass::Product;
    soak.exit_classes = vec![glance_gate::stage::ExitClass {
        code: 75,
        class: FailureClass::Environment,
    }];
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(
        "SOAK runs=10 fresh_matrices=0 chained=10 checks=100 flake_runs=0 invalid_user_runs=3\n",
    ));
    let report = run(
        &hidden_plan(vec![soak]),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );
    assert!(
        report.verdict.is_environment(),
        "three invalid runs must never be certified: {:?}",
        report.verdict
    );
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
}

fn temp_app(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "glance-gate-run-{label}-{}-{nanos}",
        std::process::id()
    ));
    let app = root.join("Glance.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).expect("app");
    std::fs::write(app.join("Contents/MacOS/Glance"), "binary").expect("binary");
    std::fs::write(app.join("Contents/Info.plist"), "plist").expect("plist");
    app
}

fn host_with_app(root: &Path, app: &Path) -> glance_gate::plan::Host {
    let mut host = host_with(root.to_path_buf(), root.join("home"), HostOs::Linux);
    host.app.fixed = app.to_path_buf();
    host
}

fn run_finished_digest(journal: &RecordingJournal) -> Option<Option<String>> {
    journal.events.iter().find_map(|event| match event {
        JournalEvent::RunFinished { bundle_digest, .. } => Some(bundle_digest.clone()),
        _ => None,
    })
}

#[test]
fn a_passing_run_records_the_whole_bundle_digest() {
    // Finding 8: the final digest is computed and carried into RunFinished, not just assumed.
    let app = temp_app("digest");
    let root = app.parent().expect("root").to_path_buf();
    let host = host_with_app(&root, &app);
    let plan = plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![stage("only", Tier::Hidden, Phase::Normal, 5, 100)],
            deferred: Vec::new(),
        },
        &Request::hidden("bundle-digest"),
        &host,
    )
    .expect("plan");
    let mut journal = RecordingJournal::default();
    let report = run(
        &plan,
        &mut FakeExecutor::default().with_execution(FakeExecution::pass("")),
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );

    let expected = glance_gate::digest::bundle_whole(&app).expect("bundle digest");
    assert_eq!(report.bundle_digest.as_deref(), Some(expected.as_str()));
    assert_eq!(run_finished_digest(&journal), Some(Some(expected)));
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn a_stage_that_changes_the_app_bundle_fails_the_run() {
    // Finding 8: a bundle modified during the run does not certify the build that started it.
    let app = temp_app("changed");
    let root = app.parent().expect("root").to_path_buf();
    let host = host_with_app(&root, &app);
    let mut mutate = stage("mutate", Tier::Hidden, Phase::Normal, 5, 100);
    mutate.action = Action::Command {
        command: CommandSpec {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!(
                    "printf changed > '{}'",
                    app.join("Contents/MacOS/Glance").display()
                ),
            ],
            env: BTreeMap::new(),
            cwd: None,
        },
    };
    let plan = plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![mutate],
            deferred: Vec::new(),
        },
        &Request::hidden("bundle-changed"),
        &host,
    )
    .expect("plan");
    let safe = support::mac_safe::MacSafe::temporary("run-bundle-change");
    safe.assert_complete();
    let mut journal = RecordingJournal::default();
    let report = run(
        &plan,
        &mut ProcessExecutor::with_parent_environment(host.clone(), safe.parent_env()),
        &mut SystemClock::new(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
    );

    assert!(
        !report.verdict.is_pass(),
        "a bundle changed mid-run must not pass: {:?}",
        report.verdict
    );
    assert_eq!(
        report.verdict.class_name(),
        "harness",
        "{:?}",
        report.verdict
    );
    let reason = match &report.verdict {
        Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason.clone(),
        Verdict::Pass => String::new(),
    };
    assert!(reason.contains("app bundle changed"), "{reason}");
    assert_eq!(report.exit_code, EXIT_HARNESS);
    let end = glance_gate::digest::bundle_whole(&app).expect("end digest");
    assert_eq!(
        report.bundle_digest.as_deref(),
        Some(end.as_str()),
        "the digest at the end of the run is recorded"
    );
    assert_eq!(run_finished_digest(&journal), Some(Some(end)));
    drop(std::fs::remove_dir_all(root));
}
