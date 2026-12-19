//! The lane runner: two children in one event loop, one guard sampler, first-failure stop and
//! not-finished outcomes. Fake executor and virtual clock only.

mod support;

use std::collections::BTreeMap;

use glance_gate::journal::JournalEvent;
use glance_gate::plan::{HostOs, Plan, Request, StageTable, plan};
use glance_gate::run::{RunOptions, StoredPolicy, run_with, run_with_lanes};
use glance_gate::schedule::{ScheduleOptions, schedule};
use glance_gate::stage::{Input, Phase, Resources, ScenarioExpectation, Stage, Tier};
use glance_gate::stored::{
    IgnoredEntry, Lookup, ResolvedInput, StageKey, StoreError, StoredPass, StoredVerdicts,
    stage_key,
};
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_PRODUCT, FailureClass, StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, SharedClock, command, healthy,
    host, stage,
};

fn table(stages: Vec<Stage>) -> StageTable {
    StageTable {
        preflight: Vec::new(),
        stages,
        deferred: Vec::new(),
    }
}

fn hidden_plan(stages: Vec<Stage>) -> Plan {
    plan(
        &table(stages),
        &Request::hidden("lanes-run"),
        &host(HostOs::MacOs),
    )
    .expect("plan")
}

fn options(lanes: u8, slots: u8) -> ScheduleOptions {
    ScheduleOptions::new(lanes, slots).expect("options")
}

fn passes(count: usize, polls: u32) -> FakeExecutor {
    let clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..count {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: polls,
        });
    }
    executor
}

/// A store the test can inspect.
#[derive(Default)]
struct MemoryStore {
    passes: BTreeMap<String, StoredPass>,
    records: Vec<StoredPass>,
    removed: Vec<String>,
}

impl StoredVerdicts for MemoryStore {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError> {
        Ok(Lookup {
            pass: self.passes.get(key.as_str()).cloned(),
            ignored: Vec::<IgnoredEntry>::new(),
        })
    }

    fn record(&mut self, pass: StoredPass) -> Result<(), StoreError> {
        self.records.push(pass.clone());
        self.passes.insert(pass.key.clone(), pass);
        Ok(())
    }

    fn remove(&mut self, key: &StageKey) -> Result<(), StoreError> {
        self.removed.push(key.as_str().to_owned());
        self.passes.remove(key.as_str());
        Ok(())
    }
}

fn stored_pass(stage: &Stage) -> StoredPass {
    let key = stage_key(stage, &[ResolvedInput::fact("test", "fixture")]).expect("key");
    StoredPass {
        schema: glance_gate::stored::STORE_SCHEMA_VERSION,
        key: key.as_str().to_owned(),
        stage_id: stage.id.clone(),
        run_id: "earlier".to_owned(),
        recorded_unix_ms: 1,
        inputs: Vec::new(),
        tools: BTreeMap::new(),
        evidence: Vec::new(),
        harness_protocol: 4,
        gate_version: "1.3.5".to_owned(),
    }
}

fn journal_outcomes(journal: &RecordingJournal) -> Vec<(String, StageOutcome)> {
    journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageFinished {
                stage_id, outcome, ..
            } => Some((stage_id.clone(), outcome.clone())),
            _ => None,
        })
        .collect()
}

/// One lane must reproduce the serial runner exactly: order, journal shape and guard samples.
#[test]
fn one_lane_is_todays_serial_run() {
    let stages = || {
        vec![
            stage("first", Tier::Hidden, Phase::Normal, 5, 100),
            stage("second", Tier::Hidden, Phase::Normal, 4, 100),
            stage("third", Tier::Hidden, Phase::Normal, 3, 100),
        ]
    };
    let plan = hidden_plan(stages());
    let mut serial_executor = passes(3, 10);
    let mut serial_journal = RecordingJournal::default();
    let mut serial_guard = ScriptedGuard::healthy();
    let serial = run_with(
        &plan,
        &mut serial_executor,
        &mut support::VirtualClock::default(),
        &mut serial_guard,
        &mut serial_journal,
        RunOptions::default(),
    );

    let mut lane_executor = passes(3, 10);
    let mut lane_journal = RecordingJournal::default();
    let mut lane_guard = ScriptedGuard::healthy();
    let lane = run_with_lanes(
        &plan,
        &mut lane_executor,
        &mut support::VirtualClock::default(),
        &mut lane_guard,
        &mut lane_journal,
        RunOptions::default(),
        ScheduleOptions::default(),
    );

    assert_eq!(serial.verdict, lane.verdict);
    assert_eq!(serial.stages, lane.stages);
    assert_eq!(serial_journal.events, lane_journal.events);
    assert_eq!(serial_guard.requested, lane_guard.requested);
    assert_eq!(serial_executor.start_priority, lane_executor.start_priority);
    assert_eq!(serial_executor.intervals(), lane_executor.intervals());
}

#[test]
fn a_failing_serial_run_matches_the_lane_runner_with_one_lane() {
    let mut failing = stage("fails", Tier::Hidden, Phase::Normal, 5, 100);
    failing.action = glance_gate::stage::Action::Command {
        command: command(support::false_program()),
    };
    let plan = hidden_plan(vec![
        stage("pass", Tier::Hidden, Phase::Normal, 5, 100),
        failing,
        stage("later", Tier::Hidden, Phase::Normal, 1, 100),
    ]);
    let mut serial_executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::fail(1));
    let mut serial_journal = RecordingJournal::default();
    let serial = run_with(
        &plan,
        &mut serial_executor,
        &mut support::VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut serial_journal,
        RunOptions::default(),
    );
    let mut lane_executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::fail(1));
    let mut lane_journal = RecordingJournal::default();
    let lane = run_with_lanes(
        &plan,
        &mut lane_executor,
        &mut support::VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut lane_journal,
        RunOptions::default(),
        ScheduleOptions::default(),
    );
    assert_eq!(serial.stages, lane.stages);
    assert_eq!(serial_journal.events, lane_journal.events);
}

#[test]
fn two_lanes_start_two_session_stages_together() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 1_000),
        stage("b", Tier::Hidden, Phase::Normal, 4, 1_000),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    executor = executor
        .with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 20,
        })
        .with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 20,
        });
    let mut journal = RecordingJournal::default();
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(report.lanes, 2);
    assert_eq!(report.session_slots, 2);
    let intervals = executor.intervals();
    assert_eq!(intervals.len(), 2);
    assert_eq!(intervals[0].1, 0, "both start at zero");
    assert_eq!(intervals[1].1, 0, "both start at zero");
    assert_eq!(intervals[0].2, intervals[1].2, "and finish together");
    let started: Vec<&str> = journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageStarted { stage_id, .. } => Some(stage_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec!["a", "b"], "both starts precede both finishes");
    let first_finish = journal
        .events
        .iter()
        .position(|event| matches!(event, JournalEvent::StageFinished { .. }))
        .expect("a finish");
    assert_eq!(
        first_finish, 3,
        "two starts (after RunStarted) before the first finish"
    );
    // The report is in plan order even though the lanes finish together.
    assert_eq!(report.stages[0].stage_id, "a");
    assert_eq!(report.stages[1].stage_id, "b");
}

#[test]
fn one_slot_keeps_four_lanes_serial_for_session_stages() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
        stage("c", Tier::Hidden, Phase::Normal, 3, 100),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..3 {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 2,
        });
    }
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(4, 1),
    );
    assert_eq!(report.verdict, Verdict::pass());
    let intervals = executor.intervals();
    for pair in intervals.windows(2) {
        assert!(
            pair[0].2.unwrap_or(0) <= pair[1].1,
            "session stages overlapped with one slot: {pair:?}"
        );
    }
}

#[test]
fn a_pasteboard_stage_does_not_overlap_another_pasteboard_stage() {
    let mut first = stage("paste-a", Tier::Hidden, Phase::Normal, 5, 100);
    first.resources = Resources::NONE.pasteboard();
    let mut second = stage("paste-b", Tier::Hidden, Phase::Normal, 4, 100);
    second.resources = Resources::NONE.pasteboard();
    let plan = hidden_plan(vec![first, second]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..2 {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 2,
        });
    }
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    let intervals = executor.intervals();
    assert!(intervals[0].2.unwrap_or(0) <= intervals[1].1);
}

#[test]
fn the_first_failure_stops_new_starts_and_ends_the_others_not_finished() {
    let plan = hidden_plan(vec![
        stage("fails", Tier::Hidden, Phase::Normal, 5, 500),
        stage("running", Tier::Hidden, Phase::Normal, 4, 2_000),
        stage("never", Tier::Hidden, Phase::Normal, 1, 100),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    executor = executor
        .with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(1),
            running_polls: 10,
        })
        .with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 100,
        });
    let mut journal = RecordingJournal::default();
    let mut store = MemoryStore::default();
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::Fresh,
        },
        options(2, 2),
    );
    assert_eq!(report.exit_code, EXIT_PRODUCT);
    let by_id: BTreeMap<String, StageOutcome> = journal_outcomes(&journal).into_iter().collect();
    assert!(matches!(by_id["fails"], StageOutcome::Fail { .. }));
    assert!(
        matches!(by_id["running"], StageOutcome::NotFinished { .. }),
        "the sibling was ended, not failed: {:?}",
        by_id["running"]
    );
    assert!(!by_id.contains_key("never"), "no new stage started");
    assert!(store.records.is_empty(), "nothing was stored");
    assert_eq!(
        executor.stop_calls.len(),
        1,
        "the running sibling was stopped"
    );
    assert_eq!(
        report.stages.len(),
        2,
        "only the started stages are reported"
    );
    assert_eq!(report.stages[0].stage_id, "fails");
    assert_eq!(report.stages[1].stage_id, "running");
}

#[test]
fn a_safety_failure_in_parallel_is_harness_and_names_every_running_stage() {
    let output = support::write_scenario_output(&[("real_cursor_unchanged", false)], false);
    let mut first = support::scenario_stage(
        "a-cursor",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        ScenarioExpectation::Pass,
    );
    first.cost_ms = 1_000;
    let mut second = support::scenario_stage(
        "b-cursor",
        glance_gate::stage::AppRole::Fixed,
        "hidden-flow",
        ScenarioExpectation::Pass,
    );
    second.cost_ms = 1_000;
    let plan = hidden_plan(vec![first, second]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..2 {
        executor = executor.with_execution(FakeExecution {
            output: output.clone(),
            exit: glance_gate::executor::ExitStatus::success(1),
            running_polls: 2,
        });
    }
    let mut journal = RecordingJournal::default();
    let mut store = MemoryStore::default();
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::Fresh,
        },
        options(2, 2),
    );
    assert!(
        matches!(
            report.verdict,
            Verdict::Fail {
                class: FailureClass::Harness,
                ..
            }
        ),
        "classed as harness: {:?}",
        report.verdict
    );
    let reason = report.verdict_reason().unwrap_or_default();
    assert!(
        reason.contains("a-cursor"),
        "names the other stage: {reason}"
    );
    assert!(reason.contains("b-cursor"), "names its own stage: {reason}");
    assert!(reason.contains("repeat the gate serially"), "{reason}");
    assert!(
        store.records.is_empty(),
        "an ambiguous safety failure is not stored"
    );
}

#[test]
fn a_watcher_violation_with_two_lanes_ends_both_as_not_finished() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..2 {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 100,
        });
    }
    let mut violation = healthy();
    violation.hidden_watcher = glance_gate::guard::WatcherHealth::Violation;
    let mut guard = ScriptedGuard::with_samples(vec![healthy(), healthy(), violation]);
    let mut journal = RecordingJournal::default();
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    let outcomes = journal_outcomes(&journal);
    assert_eq!(outcomes.len(), 2);
    for (_, outcome) in outcomes {
        assert!(
            matches!(outcome, StageOutcome::NotFinished { .. }),
            "{outcome:?}"
        );
    }
    assert_eq!(executor.stop_calls.len(), 2, "both lanes were stopped");
}

#[test]
fn one_guard_sample_covers_all_lanes() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 100),
        stage("b", Tier::Hidden, Phase::Normal, 4, 100),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..2 {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 40,
        });
    }
    let mut guard = ScriptedGuard::healthy();
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    let watches = guard
        .requested
        .iter()
        .filter(|sample| {
            matches!(
                sample,
                glance_gate::guard::GuardSample::HiddenWatch
                    | glance_gate::guard::GuardSample::HiddenStart
            )
        })
        .count();
    // Two start samples and one watch sample per half second that both lanes were running; not
    // one set per lane. HIDIdleTime never reduces the lanes.
    assert_eq!(watches, 6, "{:?}", guard.requested);
    assert_eq!(
        guard
            .requested
            .iter()
            .filter(|sample| matches!(sample, glance_gate::guard::GuardSample::HiddenEnd))
            .count(),
        2
    );
}

#[test]
fn a_call_gives_new_hidden_stages_background_priority_without_stopping_a_lane() {
    let mut in_call = healthy();
    in_call.discord_process = Some(4_321);
    let plan = hidden_plan(vec![
        stage("long", Tier::Hidden, Phase::Normal, 5, 2_000),
        stage("short", Tier::Hidden, Phase::Normal, 4, 500),
        stage("next", Tier::Hidden, Phase::Normal, 3, 500),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for polls in [40, 10, 10] {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: polls,
        });
    }
    // long starts on lane 0 with no call; short and next start with the call already active.
    // The call changes the priority, never the lane count: HIDIdleTime cannot tell the user
    // from our own synthetic events.
    let mut guard = ScriptedGuard::with_samples(vec![
        healthy(),
        in_call.clone(),
        in_call.clone(),
        in_call.clone(),
        in_call.clone(),
        in_call.clone(),
        in_call.clone(),
        in_call,
    ]);
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        executor.start_priority,
        vec![
            glance_gate::executor::Priority::Background,
            glance_gate::executor::Priority::Background,
            glance_gate::executor::Priority::Background,
        ]
    );
    let intervals = executor.intervals();
    assert_eq!(intervals.len(), 3);
    assert!(
        intervals[2].1 < intervals[0].2.unwrap_or(u64::MAX),
        "the third stage still starts on the free lane during the call: {intervals:?}"
    );
}

#[test]
fn a_reset_idle_time_from_our_own_events_does_not_reduce_the_lanes() {
    fn idle(ns: u64) -> glance_gate::guard::GuardSnapshot {
        glance_gate::guard::GuardSnapshot {
            hid_idle: Some(ns),
            ..healthy()
        }
    }
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 2_000),
        stage("b", Tier::Hidden, Phase::Normal, 4, 4_000),
        stage("c", Tier::Hidden, Phase::Normal, 3, 500),
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for polls in [40, 80, 10] {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: polls,
        });
    }
    // Two start samples with a 5 s idle; the watch samples see 1 s because our own session
    // reset it. That is not the user, so the third stage still starts on the free lane.
    let mut guard = ScriptedGuard::with_samples(vec![
        idle(5_000_000_000),
        idle(5_000_000_000),
        idle(1_000_000_000),
        idle(1_000_000_000),
        idle(1_000_000_000),
        idle(1_000_000_000),
    ]);
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    let intervals = executor.intervals();
    assert_eq!(intervals.len(), 3);
    assert!(
        intervals[2].1 < intervals[1].2.unwrap_or(u64::MAX),
        "a reset idle clock did not reduce the lanes: {intervals:?}"
    );
}

#[test]
fn a_stored_pass_needs_no_lane_and_does_not_block_another() {
    let mut stored = stage("stored", Tier::Hidden, Phase::Normal, 5, 1_000);
    stored.inputs = vec![Input::HostOs];
    let real = {
        let mut item = stage("real", Tier::Hidden, Phase::Normal, 4, 1_000);
        item.inputs = vec![Input::HostOs];
        item
    };
    let plan = hidden_plan(vec![stored.clone(), real]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    executor = executor.with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 2,
    });
    let mut store = MemoryStore::default();
    store
        .passes
        .insert(stored_pass(&stored).key.clone(), stored_pass(&stored));
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
        options(2, 2),
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert!(
        report.stages[0].stored.is_some(),
        "the stored pass was kept"
    );
    assert_eq!(executor.intervals().len(), 1, "only the real stage started");
}

#[test]
fn an_invalid_lane_count_is_an_environment_failure_not_a_panic() {
    let plan = hidden_plan(vec![stage("a", Tier::Hidden, Phase::Normal, 5, 100)]);
    let report = run_with_lanes(
        &plan,
        &mut FakeExecutor::default(),
        &mut support::VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions::default(),
        ScheduleOptions {
            lanes: 9,
            session_slots: 1,
            session_pointers: false,
        },
    );
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert!(
        report
            .verdict_reason()
            .unwrap_or_default()
            .contains("lanes")
    );
}

#[test]
fn a_solo_stage_runs_beside_nothing_in_the_runner() {
    let mut solo = stage("solo", Tier::Hidden, Phase::Normal, 5, 100);
    solo.group = glance_gate::stage::StageGroup::HiddenMemory;
    let plan = hidden_plan(vec![
        stage("hidden", Tier::Hidden, Phase::Normal, 5, 100),
        solo,
    ]);
    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for _ in 0..2 {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: 2,
        });
    }
    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions::default(),
        options(4, 4),
    );
    assert_eq!(report.verdict, Verdict::pass());
    let intervals = executor.intervals();
    assert!(
        intervals[0].2.unwrap_or(0) <= intervals[1].1,
        "the memory stage ran beside another: {intervals:?}"
    );
}

#[test]
fn the_schedule_and_the_runner_agree_on_the_start_order() {
    let plan = hidden_plan(vec![
        stage("a", Tier::Hidden, Phase::Normal, 5, 10),
        stage("b", Tier::Hidden, Phase::Normal, 1, 100),
        stage("c", Tier::Hidden, Phase::Normal, 1, 10),
    ]);
    let expected = schedule(&plan, options(2, 2)).expect("schedule");
    let expected_at_zero: Vec<&str> = expected
        .stages
        .iter()
        .filter(|scheduled| scheduled.start_ms == 0)
        .map(|scheduled| scheduled.stage_id.as_str())
        .collect();
    assert_eq!(expected_at_zero, vec!["a", "b"]);

    let mut clock = SharedClock::default();
    let mut executor = FakeExecutor::default().with_shared_clock(clock.clone());
    for polls in [2, 20, 2] {
        executor = executor.with_execution(FakeExecution {
            output: String::new(),
            exit: glance_gate::executor::ExitStatus::success(0),
            running_polls: polls,
        });
    }
    let mut journal = RecordingJournal::default();
    run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions::default(),
        options(2, 2),
    );
    let started: Vec<&str> = journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageStarted { stage_id, .. } => Some(stage_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(&started[..2], expected_at_zero.as_slice());
}
